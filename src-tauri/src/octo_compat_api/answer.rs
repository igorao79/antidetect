//! How this API answers: Octo's envelope, and errors with a code a script can
//! branch on.

use axum::{
  extract::{FromRequest, Request},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use serde_json::{json, Value};

pub(super) type ApiResult = Result<Response, ApiError>;

/// A status and either plain text or a coded error (`{"code", ...}`).
#[derive(Debug)]
pub(super) struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
  fn into_response(self) -> Response {
    let (status, code, msg) = described(self);
    // Octo's cloud calls answer `msg` and `code`; `error` is this app's own.
    let body = json!({ "success": false, "msg": msg, "data": "", "code": code, "error": msg });
    (status, Json(body)).into_response()
  }
}

/// The status, the code a script can branch on and a sentence for a person.
pub(super) fn described(ApiError(status, text): ApiError) -> (StatusCode, String, String) {
  let coded = serde_json::from_str::<Value>(&text).ok();
  let code = coded.as_ref().and_then(|body| body["code"].as_str());
  let (Some(body), Some(code)) = (&coded, code) else {
    let code = match status {
      StatusCode::NOT_FOUND => "NOT_FOUND",
      StatusCode::CONFLICT => "CONFLICT",
      StatusCode::FORBIDDEN => "FORBIDDEN",
      status if status.is_client_error() => "BAD_REQUEST",
      _ => "INTERNAL_ERROR",
    };
    return (status, code.to_string(), text);
  };
  // The code knows better than a handler that only saw a failure.
  let status = if status == StatusCode::INTERNAL_SERVER_ERROR {
    crate::api_server::manager_error_response(&text).0
  } else {
    status
  };
  let msg = match body["message"].as_str() {
    Some(message) => message.to_string(),
    None => {
      let mut msg = code.to_ascii_lowercase().replace('_', " ");
      for (name, value) in body["params"].as_object().into_iter().flatten() {
        let value = value
          .as_str()
          .map_or_else(|| value.to_string(), str::to_string);
        msg.push_str(&format!(", {name}: {value}"));
      }
      msg
    }
  };
  (status, code.to_string(), msg)
}

pub(super) fn coded(status: StatusCode, code: &str, message: impl Into<String>) -> ApiError {
  let body = json!({ "code": code, "message": message.into() });
  ApiError(status, body.to_string())
}

/// An error of the shared managers, with the status it stands for.
pub(super) fn manager_error(error: impl std::fmt::Display) -> ApiError {
  let (status, text) = crate::api_server::manager_error_response(error);
  ApiError(status, text)
}

/// A JSON body whose errors have this API's form.
pub(super) struct Body<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> FromRequest<S> for Body<T> {
  type Rejection = ApiError;

  async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
    match Json::<T>::from_request(request, state).await {
      Ok(Json(body)) => Ok(Self(body)),
      Err(rejection) => {
        let status = match rejection.status() {
          StatusCode::UNPROCESSABLE_ENTITY => StatusCode::BAD_REQUEST,
          status => status,
        };
        Err(coded(status, "VALIDATION_ERROR", rejection.body_text()))
      }
    }
  }
}

pub(super) fn bad_request(msg: impl Into<String>) -> ApiError {
  ApiError(StatusCode::BAD_REQUEST, msg.into())
}

pub(super) fn envelope(data: Value) -> Response {
  envelope_with(data, String::new())
}

pub(super) fn envelope_with(data: Value, msg: String) -> Response {
  Json(json!({ "success": true, "msg": msg, "data": data, "code": null })).into_response()
}

/// What an answer says about the fields that have no effect here.
pub(super) fn ignored_note(ignored: &[String]) -> String {
  if ignored.is_empty() {
    String::new()
  } else {
    format!("no effect here: {}", ignored.join(", "))
  }
}

#[cfg(test)]
mod tests {
  use super::super::UuidRequest;
  use super::*;
  use axum::http::header;

  #[test]
  fn an_error_has_a_code_a_sentence_and_the_status_it_stands_for() {
    let (status, code, msg) = described(ApiError(
      StatusCode::INTERNAL_SERVER_ERROR,
      crate::backend_error("PROFILE_ROUTE_REQUIRED"),
    ));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "PROFILE_ROUTE_REQUIRED");
    assert_eq!(msg, "profile route required");

    let (status, code, msg) = described(coded(StatusCode::BAD_REQUEST, "X_Y", "what to do"));
    assert_eq!(
      (status, code.as_str(), msg.as_str()),
      (StatusCode::BAD_REQUEST, "X_Y", "what to do")
    );
    let (status, code, msg) = described(manager_error(
      json!({ "code": "PROFILE_NAME_EXISTS", "params": { "name": "Shop" } }),
    ));
    assert_eq!(
      (status, code.as_str(), msg.as_str()),
      (
        StatusCode::BAD_REQUEST,
        "PROFILE_NAME_EXISTS",
        "profile name exists, name: Shop"
      )
    );
    let (status, code, _) = described(ApiError(
      StatusCode::NOT_FOUND,
      "profile x not found".into(),
    ));
    assert_eq!(
      (status, code.as_str()),
      (StatusCode::NOT_FOUND, "NOT_FOUND")
    );
  }

  #[tokio::test]
  async fn a_body_that_cannot_be_read_is_a_coded_400() {
    for body in ["{", r#"{"uuid": 5}"#] {
      let request = Request::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body))
        .unwrap();
      let Err(error) = Body::<UuidRequest>::from_request(request, &()).await else {
        panic!("{body} was read");
      };
      let (status, code, _) = described(error);
      assert_eq!(
        (status, code.as_str()),
        (StatusCode::BAD_REQUEST, "VALIDATION_ERROR")
      );
    }
  }
}
