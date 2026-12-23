//! What a profile's sync began from (fork).
//!
//! A sync reads the server's copy, then works on it for seconds or minutes.
//! Somebody may bring an earlier version of the profile back in that time, and
//! what the sync does after that would put files of two versions together. So
//! it tells the server which restore it goes by, and the server refuses it
//! after a newer one; and it reads the server's copy again before it changes
//! anything on either side, which is all there is on a server that keeps its
//! files in S3 or is from before that.

use super::engine::SyncEngine;
use super::manifest::SyncManifest;
use super::types::{SyncError, SyncResult};

/// The server's copy as it was read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Begun {
  /// Whether there was one.
  published: bool,
  /// The restore the copy goes back to.
  restored_at: Option<u64>,
  /// The last restore the server knows of, 0 for none; `None` from a server
  /// that does not say.
  last_restore: Option<u64>,
}

impl Begun {
  pub(super) fn from(read: Option<&(SyncManifest, Option<u64>)>) -> Self {
    read.map_or_else(Self::default, |(manifest, last_restore)| Self {
      published: true,
      restored_at: manifest.restored_at,
      last_restore: *last_restore,
    })
  }

  /// Whether a version was brought back between the two. A copy that is gone
  /// is another one too.
  fn is_over(self, now: Self) -> bool {
    let named_another =
      matches!((self.last_restore, now.last_restore), (Some(then), Some(now)) if then != now);
    (self.published && !now.published) || self.restored_at != now.restored_at || named_another
  }
}

impl SyncEngine {
  /// This engine for the files of a profile whose sync began from `begun`.
  pub(super) fn going_by(&self, begun: &Begun) -> Self {
    Self {
      client: self.client.clone().going_by(begun.last_restore),
      ..self.clone()
    }
  }

  /// `RestoredMeanwhile` when the server's copy went back to an earlier version
  /// since `begun`.
  pub(super) async fn refuse_restored(
    &self,
    manifest_key: &str,
    encryption_key: Option<&[u8; 32]>,
    begun: &Begun,
  ) -> SyncResult<()> {
    let read = self.read_manifest(manifest_key, encryption_key).await?;
    if begun.is_over(Begun::from(read.as_ref())) {
      return Err(SyncError::RestoredMeanwhile);
    }
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn read(restored_at: Option<u64>, last_restore: Option<u64>) -> Begun {
    let manifest = SyncManifest {
      restored_at,
      ..SyncManifest::new("p".to_string(), Vec::new())
    };
    Begun::from(Some(&(manifest, last_restore)))
  }

  #[test]
  fn a_restore_ends_what_a_sync_began_from() {
    let never = read(None, Some(0));
    assert!(!never.is_over(read(None, Some(0))));
    assert!(never.is_over(read(Some(7), Some(7))));
    assert!(read(Some(7), Some(7)).is_over(read(Some(9), Some(9))));
    // The server put the files back and left the manifest to an earlier app.
    assert!(never.is_over(read(None, Some(7))));
    assert!(never.is_over(Begun::default()), "the copy is gone");
  }

  #[test]
  fn an_earlier_server_is_judged_by_the_copy_alone() {
    let before = read(None, None);
    assert!(!before.is_over(read(None, None)));
    assert!(before.is_over(read(Some(7), None)));
    // Updated while the sync ran.
    assert!(!before.is_over(read(None, Some(0))));
  }

  #[test]
  fn a_copy_that_appeared_meanwhile_counts_only_when_it_was_brought_back() {
    let nothing = Begun::from(None);
    assert!(!nothing.is_over(Begun::from(None)));
    assert!(!nothing.is_over(read(None, Some(0))));
    assert!(nothing.is_over(read(Some(7), Some(7))));
  }

  /// A manifest on its way to the server while a version is brought back.
  mod publishing {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const KEY: &str = "profiles/p/manifest.json";

    async fn has(server: &MockServer, restored_at: Option<u64>, last_restore: Option<u64>) {
      let copy = SyncManifest {
        restored_at,
        ..SyncManifest::new("p".to_string(), Vec::new())
      };
      let mut link = json!({
        "url": format!("{}/bucket/live", server.uri()),
        "expiresAt": "2099-01-01T00:00:00Z",
      });
      if let Some(last_restore) = last_restore {
        link["lastRestore"] = last_restore.into();
      }
      for (at, answer) in [
        ("stat", json!({ "exists": true })),
        ("presign-download", link),
      ] {
        Mock::given(method("POST"))
          .and(path(format!("/v1/objects/{at}")))
          .respond_with(ResponseTemplate::new(200).set_body_json(answer))
          .mount(server)
          .await;
      }
      Mock::given(method("GET"))
        .and(path("/bucket/live"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&copy))
        .mount(server)
        .await;
    }

    /// Hands out a link and takes `times` manifests on it.
    async fn takes(server: &MockServer, stated: serde_json::Value, times: u64) {
      Mock::given(method("POST"))
        .and(path("/v1/objects/presign-upload"))
        .and(body_partial_json(stated))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
          "url": format!("{}/bucket/new", server.uri()),
          "expiresAt": "2099-01-01T00:00:00Z",
        })))
        .expect(1)
        .mount(server)
        .await;
      Mock::given(method("PUT"))
        .and(path("/bucket/new"))
        .respond_with(ResponseTemplate::new(200))
        .expect(times)
        .mount(server)
        .await;
    }

    async fn publish(server: &MockServer, begun: Begun) -> SyncResult<()> {
      let mine = SyncManifest::new("p".to_string(), Vec::new());
      SyncEngine::new(server.uri(), "token".to_string())
        .going_by(&begun)
        .upload_manifest("p", &mine, None, "", Some(&begun))
        .await
    }

    #[tokio::test]
    async fn goes_up_when_nothing_was_brought_back() {
      let server = MockServer::start().await;
      has(&server, None, Some(0)).await;
      takes(&server, json!({ "key": KEY, "lastRestore": 0 }), 1).await;
      let engine = SyncEngine::new(server.uri(), "token".to_string());
      let begun = Begun::from(engine.read_manifest(KEY, None).await.unwrap().as_ref());
      publish(&server, begun).await.unwrap();
    }

    #[tokio::test]
    async fn stays_here_when_the_copy_went_back_meanwhile() {
      for (then, now) in [
        ((None, Some(0)), (Some(9), Some(9))),
        ((None, None), (Some(9), None)),
      ] {
        let server = MockServer::start().await;
        has(&server, now.0, now.1).await;
        takes(&server, json!({ "key": KEY }), 0).await;
        let refused = publish(&server, read(then.0, then.1)).await;
        assert!(
          matches!(refused, Err(SyncError::RestoredMeanwhile)),
          "{refused:?}"
        );
      }
    }

    #[tokio::test]
    async fn the_servers_refusal_starts_the_sync_over() {
      let server = MockServer::start().await;
      Mock::given(method("POST"))
        .and(path("/v1/objects/presign-upload"))
        .respond_with(
          ResponseTemplate::new(409).set_body_json(json!({ "code": "PROFILE_RESTORED" })),
        )
        .mount(&server)
        .await;
      let refused = publish(&server, read(None, Some(0))).await;
      assert!(matches!(refused, Err(SyncError::RestoredMeanwhile)));
      let (code, _) = SyncError::RestoredMeanwhile.user_code();
      assert_eq!(code, "PROFILE_RESTORED");
    }
  }
}
