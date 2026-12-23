use super::types::*;
use reqwest::Client;
use std::time::Duration;

/// How long to wait for a storage host to accept a connection.
///
/// This client had no timeouts at all. A host that neither accepts nor refuses,
/// which is what a dropping firewall or a black-holed address looks like, held
/// every attempt for the operating system's own connect backoff: measured at
/// 21 s on Windows and 134 s on Linux. With `MAX_FILE_RETRIES` and its backoff
/// that is minutes for one file, and a profile of two hundred files reports
/// nothing for most of an hour.
///
/// Matches the pre-flight probe, so a host that fails the check fails a
/// transfer the same way and in the same time.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// How long a transfer may make no progress at all.
///
/// Deliberately an inactivity timeout and not a deadline on the whole request.
/// Profile files run to tens of megabytes and a slow link is not a broken one,
/// so a total timeout would start failing syncs that were working. This fires
/// only when nothing arrives for a full minute.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Transfers through a sync server's own URLs (a server that encrypts at
/// rest) at a time, across every profile this app syncs: such a server
/// serves a limited number per account, and more only wait there.
const SERVER_TRANSFERS: usize = 6;
static SERVER_TRANSFER_SLOTS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
  std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(SERVER_TRANSFERS)));
/// The path of a sync server's own transfer URLs.
const SERVER_TRANSFER_PATH: &str = "/v1/transfer?";

/// How long a busy answer (503, 429) is tried again before the transfer
/// fails, and the longest single wait.
const BUSY_BUDGET: Duration = Duration::from_secs(300);
const BUSY_WAIT_MAX: Duration = Duration::from_secs(30);

/// What a busy answer asks to wait, in seconds.
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
  response
    .headers()
    .get(reqwest::header::RETRY_AFTER)?
    .to_str()
    .ok()?
    .trim()
    .parse()
    .ok()
    .map(Duration::from_secs)
}

/// Tries per part of an upload in parts. The file's own retries come on top.
const PART_ATTEMPTS: u32 = 3;
const PART_RETRY_DELAY: Duration = Duration::from_secs(1);
/// The size of a file uploaded in parts, which the server checks every part against.
const UPLOAD_LENGTH_HEADER: &str = "x-donut-upload-length";

/// The server's answer to the start of an upload in parts.
#[derive(serde::Deserialize)]
struct PartsStarted {
  upload: String,
  #[serde(rename = "partSize")]
  part_size: u64,
  parts: u64,
}

/// `url` with `pairs` added to its query.
fn with_query(url: &str, pairs: &[(&str, &str)]) -> SyncResult<String> {
  let mut url = reqwest::Url::parse(url)
    .map_err(|e| SyncError::NetworkError(format!("Invalid transfer URL: {e}")))?;
  url.query_pairs_mut().extend_pairs(pairs);
  Ok(url.into())
}

/// How long an idle connection is kept. Below the five seconds after which a
/// Node server closes one: a request sent into that moment fails.
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(4);

/// One stretch of syncing with one server. Leaving the server ends it: what
/// still runs for it gets `Cancelled` at its next word to the server, so no
/// late download lands beside what the next server brings.
struct Run {
  over: tokio::sync::watch::Sender<bool>,
}

impl Run {
  fn new() -> std::sync::Arc<Self> {
    std::sync::Arc::new(Self {
      over: tokio::sync::watch::Sender::new(false),
    })
  }
}

static RUN: std::sync::LazyLock<std::sync::Mutex<std::sync::Arc<Run>>> =
  std::sync::LazyLock::new(|| std::sync::Mutex::new(Run::new()));

/// Ends the current run and waits until nothing works for it any more, for at
/// most `limit`. `false` when something still did.
pub(super) async fn end_run(limit: Duration) -> bool {
  let ended = {
    let mut current = RUN
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::replace(&mut *current, Run::new())
  };
  ended.over.send_replace(true);
  let started = std::time::Instant::now();
  while std::sync::Arc::strong_count(&ended) > 1 {
    if started.elapsed() > limit {
      return false;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
  }
  true
}

/// The current run, taken before the settings a client is built from are read:
/// settings of a server being left then come with the run that ends with it.
#[derive(Clone)]
pub(super) struct RunHandle(std::sync::Arc<Run>);

impl RunHandle {
  pub(super) fn current() -> Self {
    Self(
      RUN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone(),
    )
  }
}

/// The server's refusal of a sync that began before a restore.
fn is_restored_meanwhile(status: reqwest::StatusCode, body: &str) -> bool {
  status == reqwest::StatusCode::CONFLICT && body.contains("\"PROFILE_RESTORED\"")
}

#[derive(Clone)]
pub struct SyncClient {
  client: Client,
  base_url: String,
  token: String,
  run: Option<RunHandle>,
  last_restore: Option<u64>,
}

impl SyncClient {
  pub fn new(base_url: String, token: String) -> Self {
    Self {
      client: Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .build()
        // A builder failure here means the TLS backend did not start. The
        // default client cannot transfer either, so fall back and let the first
        // real request report it, rather than making this constructor fallible
        // for a condition no caller can act on.
        .unwrap_or_default(),
      base_url: base_url.trim_end_matches('/').to_string(),
      token,
      run: None,
      last_restore: None,
    }
  }

  /// This client for one profile's files, going by the restore the server
  /// last named (`begun.rs`).
  pub(super) fn going_by(self, last_restore: Option<u64>) -> Self {
    Self {
      last_restore,
      ..self
    }
  }

  /// This client, answering only while `run` lasts.
  pub(super) fn during(self, run: RunHandle) -> Self {
    Self {
      run: Some(run),
      ..self
    }
  }

  /// This client for a caller that outlives the run: a lease is given back to
  /// the server it was taken from.
  pub(super) fn beyond_runs(self) -> Self {
    Self { run: None, ..self }
  }

  /// `work`, or `Cancelled` as soon as the run this client belongs to is over.
  async fn while_running<T>(
    &self,
    work: impl std::future::Future<Output = SyncResult<T>>,
  ) -> SyncResult<T> {
    let Some(RunHandle(run)) = &self.run else {
      return work.await;
    };
    let mut over = run.over.subscribe();
    tokio::select! {
      biased;
      _ = over.wait_for(|over| *over) => Err(SyncError::Cancelled),
      done = work => done,
    }
  }

  fn url(&self, path: &str) -> String {
    format!("{}/v1/objects/{}", self.base_url, path)
  }

  pub async fn stat(&self, key: &str) -> SyncResult<StatResponse> {
    self
      .post_json(
        "stat",
        &StatRequest {
          key: key.to_string(),
        },
      )
      .await
  }

  pub async fn presign_upload(
    &self,
    key: &str,
    content_type: Option<&str>,
  ) -> SyncResult<PresignUploadResponse> {
    self
      .presign_upload_with_metadata(key, content_type, None)
      .await
  }

  /// Presign an upload, asking the server to sign `metadata` into the object as
  /// `x-amz-meta-*`. The response echoes the metadata the server actually signed
  /// (empty/None on older servers); the caller must send exactly that back on
  /// the PUT via `upload_bytes_with_metadata`.
  pub async fn presign_upload_with_metadata(
    &self,
    key: &str,
    content_type: Option<&str>,
    metadata: Option<std::collections::HashMap<String, String>>,
  ) -> SyncResult<PresignUploadResponse> {
    self
      .post_json(
        "presign-upload",
        &PresignUploadRequest {
          key: key.to_string(),
          content_type: content_type.map(|s| s.to_string()),
          expires_in: Some(3600),
          metadata,
          last_restore: self.last_restore,
        },
      )
      .await
  }

  pub async fn presign_download(&self, key: &str) -> SyncResult<PresignDownloadResponse> {
    self
      .post_json(
        "presign-download",
        &PresignDownloadRequest {
          key: key.to_string(),
          expires_in: Some(3600),
        },
      )
      .await
  }

  pub async fn delete(&self, key: &str, tombstone_key: Option<&str>) -> SyncResult<DeleteResponse> {
    self
      .post_json(
        "delete",
        &DeleteRequest {
          key: key.to_string(),
          tombstone_key: tombstone_key.map(|s| s.to_string()),
          deleted_at: Some(chrono::Utc::now().to_rfc3339()),
          last_restore: self.last_restore,
        },
      )
      .await
  }

  pub async fn list(&self, prefix: &str) -> SyncResult<ListResponse> {
    self.list_page(prefix, None).await
  }

  async fn list_page(
    &self,
    prefix: &str,
    continuation_token: Option<String>,
  ) -> SyncResult<ListResponse> {
    self
      .post_json(
        "list",
        &ListRequest {
          prefix: prefix.to_string(),
          max_keys: Some(1000),
          continuation_token,
        },
      )
      .await
  }

  /// List all objects under a prefix, paginating through all results
  pub async fn list_all(&self, prefix: &str) -> SyncResult<Vec<ListObject>> {
    let mut all_objects = Vec::new();
    let mut continuation_token: Option<String> = None;

    loop {
      let response = self.list_page(prefix, continuation_token).await?;
      all_objects.extend(response.objects);

      if !response.is_truncated {
        break;
      }
      continuation_token = response.next_continuation_token;
      if continuation_token.is_none() {
        break;
      }
    }

    Ok(all_objects)
  }

  /// Uploads to a presign answer: through `transfer` when the server offers
  /// it, else to `presigned_url`.
  pub async fn upload_bytes(
    &self,
    presigned_url: &str,
    transfer: Option<&SealedTransfer>,
    data: &[u8],
    content_type: Option<&str>,
  ) -> SyncResult<()> {
    self
      .upload_bytes_with_metadata(presigned_url, transfer, data, content_type, None)
      .await
  }

  /// `upload_bytes`, sending `metadata` as `x-amz-meta-*` headers. These MUST
  /// be exactly the metadata the presign signed (from
  /// `PresignUploadResponse::metadata`) or the upload is refused.
  pub async fn upload_bytes_with_metadata(
    &self,
    presigned_url: &str,
    transfer: Option<&SealedTransfer>,
    data: &[u8],
    content_type: Option<&str>,
    metadata: Option<&std::collections::HashMap<String, String>>,
  ) -> SyncResult<()> {
    let _slot = match transfer {
      Some(_) => Some(
        SERVER_TRANSFER_SLOTS
          .clone()
          .acquire_owned()
          .await
          .expect("the semaphore is never closed"),
      ),
      None => None,
    };
    self
      .while_running(async {
        match transfer {
          Some(transfer) if data.len() as u64 > transfer.part_size => {
            self
              .upload_in_parts(transfer, data, content_type, metadata)
              .await
          }
          Some(transfer) => {
            self
              .put_once(&transfer.url, data, content_type, metadata)
              .await
          }
          None => {
            self
              .put_once(presigned_url, data, content_type, metadata)
              .await
          }
        }
      })
      .await
  }

  fn with_upload_headers(
    mut req: reqwest::RequestBuilder,
    content_type: Option<&str>,
    metadata: Option<&std::collections::HashMap<String, String>>,
  ) -> reqwest::RequestBuilder {
    if let Some(ct) = content_type {
      req = req.header("Content-Type", ct);
    }
    for (k, v) in metadata.into_iter().flatten() {
      req = req.header(format!("x-amz-meta-{k}"), v);
    }
    req
  }

  /// Sends `build()`. For a sync server's own transfer URL, again while the
  /// answer is busy (503, 429), waiting what Retry-After asks or a growing
  /// backoff, for at most `BUSY_BUDGET`: that server limits transfers per
  /// account. Storage's own answers go back at once, to the file's retries.
  async fn send_patiently(
    &self,
    url: &str,
    build: impl Fn() -> reqwest::RequestBuilder,
  ) -> SyncResult<reqwest::Response> {
    let patient = url.contains(SERVER_TRANSFER_PATH);
    let started = std::time::Instant::now();
    let mut backoff = Duration::from_secs(1);
    loop {
      // The storage host here may come from a presigned URL, so on a
      // self-hosted server it is whatever the server signed against,
      // frequently an address only the server can resolve. `reqwest`'s own
      // Display collapses that to "error sending request"; report the
      // innermost cause and the host it names.
      let response = build()
        .send()
        .await
        .map_err(|e| SyncError::NetworkError(super::preflight::transport_reason_for(url, &e)))?;
      let busy = matches!(response.status().as_u16(), 429 | 503);
      let wait = retry_after(&response).unwrap_or(backoff).min(BUSY_WAIT_MAX);
      if !patient || !busy || started.elapsed() + wait > BUSY_BUDGET {
        return Ok(response);
      }
      log::debug!("Transfer busy, waiting wait_ms={}", wait.as_millis());
      tokio::time::sleep(wait).await;
      backoff = (backoff * 2).min(BUSY_WAIT_MAX);
    }
  }

  /// Sends a request of an upload in parts; any answer but a success is an
  /// error carrying the server's own words.
  async fn send_part_request(
    &self,
    url: &str,
    build: impl Fn() -> reqwest::RequestBuilder,
  ) -> SyncResult<reqwest::Response> {
    let response = self.send_patiently(url, build).await?;
    if !response.status().is_success() {
      let status = response.status();
      let body = response.text().await.unwrap_or_default();
      if is_restored_meanwhile(status, &body) {
        return Err(SyncError::RestoredMeanwhile);
      }
      return Err(SyncError::NetworkError(format!(
        "Upload failed with status {status}: {body}"
      )));
    }
    Ok(response)
  }

  /// The server's protocol for files larger than one request may carry:
  /// start with the size, send each part (retried on its own), then join
  /// them. A failure aborts the upload, so storage keeps nothing half done.
  async fn upload_in_parts(
    &self,
    transfer: &SealedTransfer,
    data: &[u8],
    content_type: Option<&str>,
    metadata: Option<&std::collections::HashMap<String, String>>,
  ) -> SyncResult<()> {
    let start = || {
      Self::with_upload_headers(
        self
          .client
          .post(&transfer.url)
          .header(UPLOAD_LENGTH_HEADER, data.len().to_string())
          .header("Content-Length", "0"),
        content_type,
        metadata,
      )
    };
    let started: PartsStarted = self
      .send_part_request(&transfer.url, start)
      .await?
      .json()
      .await
      .map_err(|e| SyncError::SerializationError(e.to_string()))?;
    let outcome = self.send_parts(transfer, &started, data).await;
    if outcome.is_err() {
      let abort = with_query(&transfer.url, &[("upload", &started.upload)])?;
      if let Err(e) = self.client.delete(&abort).send().await {
        log::debug!("Upload abort failed err=\"{e}\"");
      }
    }
    outcome
  }

  async fn send_parts(
    &self,
    transfer: &SealedTransfer,
    started: &PartsStarted,
    data: &[u8],
  ) -> SyncResult<()> {
    let part_size = usize::try_from(started.part_size)
      .ok()
      .filter(|size| *size > 0)
      .ok_or_else(|| SyncError::InvalidData("The server gave no part size".to_string()))?;
    let chunks: Vec<&[u8]> = data.chunks(part_size).collect();
    if chunks.len() as u64 != started.parts {
      return Err(SyncError::InvalidData(format!(
        "The server expects {} parts, the file has {}",
        started.parts,
        chunks.len()
      )));
    }
    let mut etags = Vec::with_capacity(chunks.len());
    for (index, chunk) in chunks.iter().enumerate() {
      let number = (index + 1).to_string();
      let url = with_query(
        &transfer.url,
        &[("upload", &started.upload), ("part", &number)],
      )?;
      let mut attempt = 0;
      let etag = loop {
        attempt += 1;
        let req = || {
          self
            .client
            .put(&url)
            .header("Content-Length", chunk.len().to_string())
            .body(chunk.to_vec())
        };
        match self.send_part_request(&url, req).await {
          Ok(response) => {
            break response
              .headers()
              .get("etag")
              .and_then(|v| v.to_str().ok())
              .map(str::to_string)
              .ok_or_else(|| {
                SyncError::InvalidData(format!("Part {number} came back without an ETag"))
              })?;
          }
          Err(e) if attempt >= PART_ATTEMPTS => return Err(e),
          Err(e) => {
            log::debug!("Part retry part={number} attempt={attempt} err=\"{e}\"");
            tokio::time::sleep(PART_RETRY_DELAY * attempt).await;
          }
        }
      };
      etags.push(etag);
    }
    let complete = with_query(
      &transfer.url,
      &[("upload", &started.upload), ("op", "complete")],
    )?;
    let req = || {
      self
        .client
        .post(&complete)
        .json(&serde_json::json!({ "parts": etags }))
    };
    self.send_part_request(&complete, req).await.map(|_| ())
  }

  /// One PUT, as S3 takes it.
  async fn put_once(
    &self,
    presigned_url: &str,
    data: &[u8],
    content_type: Option<&str>,
    metadata: Option<&std::collections::HashMap<String, String>>,
  ) -> SyncResult<()> {
    let req = || {
      Self::with_upload_headers(
        self
          .client
          .put(presigned_url)
          .header("Content-Length", data.len().to_string())
          .body(data.to_vec()),
        content_type,
        metadata,
      )
    };
    let response = self.send_patiently(presigned_url, req).await?;

    if !response.status().is_success() {
      let status = response.status();
      let body = response.text().await.unwrap_or_default();
      if is_restored_meanwhile(status, &body) {
        return Err(SyncError::RestoredMeanwhile);
      }
      return Err(SyncError::NetworkError(format!(
        "Upload failed with status {status}: {body}"
      )));
    }

    Ok(())
  }

  pub async fn download_bytes(&self, presigned_url: &str) -> SyncResult<Vec<u8>> {
    let _slot = match presigned_url.contains(SERVER_TRANSFER_PATH) {
      true => Some(
        SERVER_TRANSFER_SLOTS
          .clone()
          .acquire_owned()
          .await
          .expect("the semaphore is never closed"),
      ),
      false => None,
    };
    self
      .while_running(async {
        let response = self
          .send_patiently(presigned_url, || self.client.get(presigned_url))
          .await?;
        if !response.status().is_success() {
          return Err(SyncError::NetworkError(format!(
            "Download failed with status: {}",
            response.status()
          )));
        }
        response
          .bytes()
          .await
          .map(|b| b.to_vec())
          .map_err(|e| SyncError::NetworkError(e.to_string()))
      })
      .await
  }

  pub async fn presign_upload_batch(
    &self,
    items: Vec<(String, Option<String>)>,
  ) -> SyncResult<PresignUploadBatchResponse> {
    let chunk_size = 500;
    let mut all_items = Vec::new();

    for chunk in items.chunks(chunk_size) {
      let request = PresignUploadBatchRequest {
        items: chunk
          .iter()
          .map(|(key, content_type)| PresignUploadBatchItem {
            key: key.clone(),
            content_type: content_type.clone(),
          })
          .collect(),
        expires_in: Some(3600),
        last_restore: self.last_restore,
      };

      let batch_response: PresignUploadBatchResponse =
        self.post_json("presign-upload-batch", &request).await?;

      all_items.extend(batch_response.items);
    }

    Ok(PresignUploadBatchResponse { items: all_items })
  }

  pub async fn presign_download_batch(
    &self,
    keys: Vec<String>,
  ) -> SyncResult<PresignDownloadBatchResponse> {
    let chunk_size = 500;
    let mut all_items = Vec::new();

    for chunk in keys.chunks(chunk_size) {
      let request = PresignDownloadBatchRequest {
        keys: chunk.to_vec(),
        expires_in: Some(3600),
      };

      let batch_response: PresignDownloadBatchResponse =
        self.post_json("presign-download-batch", &request).await?;

      all_items.extend(batch_response.items);
    }

    Ok(PresignDownloadBatchResponse { items: all_items })
  }

  pub async fn delete_prefix(
    &self,
    prefix: &str,
    tombstone_key: Option<&str>,
  ) -> SyncResult<DeletePrefixResponse> {
    self
      .post_json(
        "delete-prefix",
        &DeletePrefixRequest {
          prefix: prefix.to_string(),
          tombstone_key: tombstone_key.map(|s| s.to_string()),
          deleted_at: Some(chrono::Utc::now().to_rfc3339()),
        },
      )
      .await
  }

  /// One request to the server's object routes. They may be repeated: a
  /// connection that broke before the answer is tried once more.
  async fn post_json<B: serde::Serialize, T: serde::de::DeserializeOwned>(
    &self,
    path: &str,
    body: &B,
  ) -> SyncResult<T> {
    self.post(path, body, true).await
  }

  async fn post<B: serde::Serialize, T: serde::de::DeserializeOwned>(
    &self,
    path: &str,
    body: &B,
    may_repeat: bool,
  ) -> SyncResult<T> {
    self
      .while_running(async {
        let request = || {
          self
            .client
            .post(self.url(path))
            .header("Authorization", format!("Bearer {}", self.token))
            .json(body)
            .send()
        };
        let response = match request().await {
          Err(e) if may_repeat && !e.is_connect() && !e.is_timeout() => request().await,
          answer => answer,
        }
        .map_err(|e| SyncError::NetworkError(e.to_string()))?;

        let status = response.status();
        if status.is_success() {
          return response
            .json()
            .await
            .map_err(|e| SyncError::SerializationError(e.to_string()));
        }
        let body = response.text().await.unwrap_or_default();
        if is_restored_meanwhile(status, &body) {
          return Err(SyncError::RestoredMeanwhile);
        }
        if status.is_client_error() {
          return Err(SyncError::AuthError(format!("({status}) {body}")));
        }
        // A web server in front answers with a page of its own.
        let said = if body.starts_with('{') { &body } else { "" };
        Err(SyncError::NetworkError(format!(
          "Server answered with status: {} {said}",
          status.as_u16()
        )))
      })
      .await
  }

  /// A call to the server's profile lease routes (`/v1/locks/<route>`): the
  /// status and the JSON body, or `Null` for a body that is not JSON. Only a
  /// failure to reach the server is an error.
  pub async fn lease(
    &self,
    route: &str,
    body: &serde_json::Value,
  ) -> SyncResult<(u16, serde_json::Value)> {
    let response = self
      .client
      .post(format!("{}/v1/locks/{route}", self.base_url))
      .header("Authorization", format!("Bearer {}", self.token))
      .timeout(Duration::from_secs(20))
      .json(body)
      .send()
      .await
      .map_err(|e| SyncError::NetworkError(e.to_string()))?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    Ok((
      status,
      serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
    ))
  }

  pub async fn snapshots_list(
    &self,
    profile_root: &str,
  ) -> SyncResult<Vec<super::restore_points::RestorePoint>> {
    #[derive(serde::Deserialize)]
    struct Listed {
      snapshots: Vec<super::restore_points::RestorePoint>,
    }
    let listed: Listed = self
      .post_json(
        "snapshots/list",
        &serde_json::json!({ "profileRoot": profile_root }),
      )
      .await?;
    Ok(listed.snapshots)
  }

  /// `keep` is a point the new one must not push out. A server from before
  /// that kind of request leaves it unread.
  pub async fn snapshots_create(
    &self,
    profile_root: &str,
    kind: &str,
    keep: Option<&str>,
  ) -> SyncResult<super::restore_points::RestorePoint> {
    let mut body = serde_json::json!({ "profileRoot": profile_root, "kind": kind });
    if let Some(keep) = keep {
      body["keep"] = keep.into();
    }
    self.post_json("snapshots/create", &body).await
  }

  pub async fn snapshots_delete(&self, profile_root: &str, id: &str) -> SyncResult<()> {
    let _: serde_json::Value = self
      .post_json(
        "snapshots/delete",
        &serde_json::json!({ "profileRoot": profile_root, "id": id }),
      )
      .await?;
    Ok(())
  }

  /// Puts a point's files in place of the live ones; `lease` is the token of
  /// the lease this device holds on the profile. Sent once: a second one would
  /// find the version in place and hide what the first had to say of the files
  /// it replaced.
  pub async fn snapshots_restore_files(
    &self,
    profile_root: &str,
    id: &str,
    lease: Option<&str>,
  ) -> SyncResult<super::restore_points::PutBack> {
    let mut body = serde_json::json!({ "profileRoot": profile_root, "id": id });
    if let Some(token) = lease {
      body["leaseToken"] = token.into();
    }
    self.post("snapshots/restore-files", &body, false).await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::HashMap;
  use std::sync::atomic::{AtomicUsize, Ordering};
  use std::sync::Arc;
  use tokio::io::AsyncReadExt;
  use wiremock::matchers::{body_bytes, body_json, header, method, path, query_param};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  fn client() -> SyncClient {
    SyncClient::new("http://127.0.0.1:1".to_string(), "unused".to_string())
  }

  fn transfer(server: &MockServer, part_size: u64) -> SealedTransfer {
    SealedTransfer {
      url: format!("{}/v1/transfer?key=k&expires=1&sig=s", server.uri()),
      part_size,
    }
  }

  fn meta() -> HashMap<String, String> {
    HashMap::from([("updated-at".to_string(), "7".to_string())])
  }

  #[tokio::test]
  async fn without_a_transfer_the_presigned_url_takes_the_file() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
      .and(path("/bucket/k"))
      .and(body_bytes(b"data".to_vec()))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    client()
      .upload_bytes(&format!("{}/bucket/k", server.uri()), None, b"data", None)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn a_file_within_one_part_goes_through_the_server_in_one_request() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
      .and(path("/v1/transfer"))
      .and(header("x-amz-meta-updated-at", "7"))
      .and(header("content-type", "application/json"))
      .and(body_bytes(b"data".to_vec()))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    client()
      .upload_bytes_with_metadata(
        "https://storage.invalid/never",
        Some(&transfer(&server, 4)),
        b"data",
        Some("application/json"),
        Some(&meta()),
      )
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn a_larger_file_goes_up_in_parts_and_a_failed_part_is_sent_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/v1/transfer"))
      .and(header("x-donut-upload-length", "10"))
      .and(header("x-amz-meta-updated-at", "7"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(serde_json::json!({ "upload": "T.1", "partSize": 4, "parts": 3 })),
      )
      .expect(1)
      .mount(&server)
      .await;
    for (part, body) in [("1", &b"0123"[..]), ("2", b"4567"), ("3", b"89")] {
      if part == "2" {
        Mock::given(method("PUT"))
          .and(query_param("part", part))
          .respond_with(ResponseTemplate::new(503))
          .up_to_n_times(1)
          .with_priority(1)
          .mount(&server)
          .await;
      }
      Mock::given(method("PUT"))
        .and(query_param("upload", "T.1"))
        .and(query_param("part", part))
        .and(query_param("key", "k"))
        .and(body_bytes(body.to_vec()))
        .respond_with(ResponseTemplate::new(200).insert_header("etag", format!("\"e{part}\"")))
        .expect(1)
        .mount(&server)
        .await;
    }
    Mock::given(method("POST"))
      .and(query_param("op", "complete"))
      .and(query_param("upload", "T.1"))
      .and(body_json(
        serde_json::json!({ "parts": ["\"e1\"", "\"e2\"", "\"e3\""] }),
      ))
      .respond_with(ResponseTemplate::new(200))
      .expect(1)
      .mount(&server)
      .await;
    client()
      .upload_bytes_with_metadata(
        "https://storage.invalid/never",
        Some(&transfer(&server, 4)),
        b"0123456789",
        None,
        Some(&meta()),
      )
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn a_part_that_keeps_failing_aborts_the_upload() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/v1/transfer"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(serde_json::json!({ "upload": "T.2", "partSize": 4, "parts": 2 })),
      )
      .mount(&server)
      .await;
    Mock::given(method("PUT"))
      .respond_with(ResponseTemplate::new(500).set_body_string("no"))
      .expect(u64::from(PART_ATTEMPTS))
      .mount(&server)
      .await;
    Mock::given(method("DELETE"))
      .and(query_param("upload", "T.2"))
      .respond_with(ResponseTemplate::new(204))
      .expect(1)
      .mount(&server)
      .await;
    let error = client()
      .upload_bytes(
        "https://storage.invalid/never",
        Some(&transfer(&server, 4)),
        b"01234567",
        None,
      )
      .await
      .unwrap_err();
    assert!(error.to_string().contains("500"), "{error}");
  }

  #[tokio::test]
  async fn a_part_count_that_disagrees_with_the_file_is_refused_before_sending() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(serde_json::json!({ "upload": "T.3", "partSize": 4, "parts": 5 })),
      )
      .mount(&server)
      .await;
    Mock::given(method("DELETE"))
      .respond_with(ResponseTemplate::new(204))
      .expect(1)
      .mount(&server)
      .await;
    assert!(client()
      .upload_bytes(
        "https://x.invalid",
        Some(&transfer(&server, 4)),
        b"0123456",
        None
      )
      .await
      .is_err());
  }

  #[tokio::test]
  async fn a_busy_server_is_waited_for_as_it_asks() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "1"))
      .up_to_n_times(2)
      .with_priority(1)
      .mount(&server)
      .await;
    Mock::given(method("GET"))
      .respond_with(ResponseTemplate::new(200).set_body_bytes(b"done".to_vec()))
      .expect(1)
      .mount(&server)
      .await;
    let started = std::time::Instant::now();
    let url = format!("{}/v1/transfer?key=k&expires=1&sig=s", server.uri());
    assert_eq!(client().download_bytes(&url).await.unwrap(), b"done");
    assert!(
      started.elapsed() >= Duration::from_secs(2),
      "waited Retry-After twice"
    );
  }

  #[tokio::test]
  async fn a_busy_storage_url_fails_at_once_for_the_file_retries() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "30"))
      .expect(1)
      .mount(&server)
      .await;
    let url = format!("{}/bucket/k?X-Amz-Signature=s", server.uri());
    assert!(client().download_bytes(&url).await.is_err());
  }

  /// Takes every request and hangs up without an answer. Counts them.
  async fn server_that_hangs_up() -> (SyncClient, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let taken = Arc::new(AtomicUsize::new(0));
    let count = taken.clone();
    tokio::spawn(async move {
      while let Ok((mut connection, _)) = listener.accept().await {
        count.fetch_add(1, Ordering::SeqCst);
        let _ = connection.read(&mut [0; 4096]).await;
      }
    });
    (SyncClient::new(url, "unused".to_string()), taken)
  }

  #[tokio::test]
  async fn a_restore_is_not_sent_again_when_its_answer_is_lost() {
    let (client, taken) = server_that_hangs_up().await;
    let lost = client
      .snapshots_restore_files("profiles/p/", "v", None)
      .await
      .unwrap_err();
    // Not a refusal: it may have been done (`restore_points::NotReplaced`).
    assert!(matches!(lost, SyncError::NetworkError(_)), "{lost}");
    assert_eq!(taken.load(Ordering::SeqCst), 1);

    client.snapshots_list("profiles/p/").await.unwrap_err();
    assert_eq!(taken.load(Ordering::SeqCst), 3, "a question is asked again");
  }

  #[test]
  fn answers_from_servers_that_do_not_seal_have_no_transfer() {
    let old: PresignUploadResponse =
      serde_json::from_str(r#"{"url":"u","expiresAt":"t"}"#).unwrap();
    assert_eq!(old.transfer, None);
    let new: PresignUploadBatchItemResponse = serde_json::from_str(
      r#"{"key":"k","url":"u","expiresAt":"t","transfer":{"url":"v","partSize":8388608}}"#,
    )
    .unwrap();
    assert_eq!(
      new.transfer,
      Some(SealedTransfer {
        url: "v".to_string(),
        part_size: 8_388_608
      })
    );
  }
}
