use super::*;
use crate::storage::tests::TestDatabase;
use tower::ServiceExt;
use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn dashboard_kind_round_trips_through_knowledge_storage() {
    let (_directory, storage) = status_storage().await;
    let app = router("http://localhost".parse().unwrap(), storage);
    let body = json!({
        "title":"Checkout operations",
        "kind":"dashboard",
        "status":"published",
        "content":"{\"title\":\"Checkout operations\",\"source\":\"grafana\",\"panels\":[]}",
        "tags":["dashboard","grafana"]
    });
    let response = app
        .clone()
        .oneshot(json_request("/api/knowledge", body))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = axum::body::to_bytes(response.into_body(), 65_536)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(created["entry"]["kind"], "dashboard");
    assert_eq!(created["entry"]["status"], "published");
    assert!(created["entry"]["content"]
        .as_str()
        .unwrap()
        .contains("grafana"));
}

#[tokio::test]
async fn knowledge_routes_manage_entries_and_enforce_revisions() {
    let (_directory, storage) = status_storage().await;
    let default_playbook = storage
        .knowledge_entries()
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.is_default)
        .unwrap();
    let app = router("http://localhost".parse().unwrap(), storage);
    let default_path = format!("/api/knowledge/{}", default_playbook.id);
    let protected = app
        .clone()
        .oneshot(model_request(
            Method::DELETE,
            &default_path,
            None,
            Some(&default_playbook.revision),
        ))
        .await
        .unwrap();
    assert_eq!(protected.status(), StatusCode::BAD_REQUEST);
    let body = json!({"title":"Database recovery", "kind":"runbook", "status":"draft", "content":"Check the connection pool"});
    let response = app
        .clone()
        .oneshot(json_request("/api/knowledge", body.clone()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = axum::body::to_bytes(response.into_body(), 65_536)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let id = created["entry"]["id"].as_str().unwrap();
    let revision = created["entry"]["revision"].as_str().unwrap();
    let path = format!("/api/knowledge/{id}");
    let response = app
        .clone()
        .oneshot(model_request(Method::PUT, &path, Some(body.clone()), None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PRECONDITION_REQUIRED);
    let mut published = body.clone();
    published["status"] = json!("published");
    let response = app
        .clone()
        .oneshot(model_request(
            Method::PUT,
            &path,
            Some(published),
            Some(revision),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 65_536)
        .await
        .unwrap();
    let updated: Value = serde_json::from_slice(&bytes).unwrap();
    let current = updated["entry"]["revision"].as_str().unwrap();
    assert_ne!(current, revision);
    assert_eq!(updated["entry"]["status"], "published");
    for method in [Method::PUT, Method::DELETE] {
        let payload = (method == Method::PUT).then(|| body.clone());
        let response = app
            .clone()
            .oneshot(model_request(method, &path, payload, Some(revision)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
    for target in [&path, "/api/knowledge"] {
        assert_eq!(
            app.clone()
                .oneshot(model_request(Method::GET, target, None, None))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        app.clone()
            .oneshot(model_request(Method::DELETE, &path, None, Some(current)))
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let response = app
        .clone()
        .oneshot(model_request(Method::GET, &path, None, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    for (field, value) in [
        ("content", json!("")),
        ("source_url", json!("javascript:alert(1)")),
    ] {
        let mut invalid = body.clone();
        invalid[field] = value;
        assert_eq!(
            app.clone()
                .oneshot(json_request("/api/knowledge", invalid))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let mut forged = body;
    forged["revision"] = json!("client-controlled");
    assert_eq!(
        app.oneshot(json_request("/api/knowledge", forged))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn knowledge_playbooks_round_trip_bounded_query_steps() {
    let (_directory, storage) = status_storage().await;
    let app = router("http://localhost".parse().unwrap(), storage);
    let body = json!({
        "title":"Checkout investigation defaults",
        "kind":"investigation_playbook",
        "status":"published",
        "content":"Compare current activity with the preceding window.",
        "data_view_ids":["checkout-logs"],
        "steps":[{
            "name":"Checkout errors",
            "data_view_ids":["checkout-logs"],
            "query":"service=\"checkout\"",
            "breakdown_field":"service"
        }]
    });
    let response = app
        .clone()
        .oneshot(json_request("/api/knowledge", body))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = axum::body::to_bytes(response.into_body(), 65_536)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(created["entry"]["kind"], "investigation_playbook");
    assert_eq!(
        created["entry"]["steps"][0]["query"],
        "service=\"checkout\""
    );
    assert_eq!(
        created["entry"]["steps"][0]["data_view_ids"][0],
        "checkout-logs"
    );

    let invalid = json!({
        "title":"Unscoped query",
        "kind":"investigation_playbook",
        "status":"draft",
        "content":"A query must identify its target Data View.",
        "steps":[{"name":"Query","query":"service=\"checkout\""}]
    });
    let response = app
        .oneshot(json_request("/api/knowledge", invalid))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

fn headers(revision: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::IF_MATCH, format!("\"{revision}\"").parse().unwrap());
    headers
}
fn state(storage: Storage) -> AppState {
    AppState {
        storage,
        upstream_slots: Arc::new(Semaphore::new(4)),
        ai_slots: Arc::new(Semaphore::new(4)),
        investigations: Arc::default(),
        ai_probe_timeout: Duration::from_secs(15),
    }
}

fn router(web_origin: HeaderValue, storage: Storage) -> Router {
    super::router(web_origin, storage, Duration::from_secs(15))
}

fn json_request(path: &str, body: Value) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap()
}

fn model_request(
    method: Method,
    path: &str,
    body: Option<Value>,
    revision: Option<&str>,
) -> axum::http::Request<axum::body::Body> {
    let mut builder = axum::http::Request::builder().method(method).uri(path);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(revision) = revision {
        builder = builder.header(header::IF_MATCH, format!("\"{revision}\""));
    }
    builder
        .body(
            body.map(|value| axum::body::Body::from(value.to_string()))
                .unwrap_or_else(axum::body::Body::empty),
        )
        .unwrap()
}

#[tokio::test]
async fn filesystem_ai_conversation_routes_read_continue_and_delete_history() {
    let (_directory, storage) = status_storage().await;
    let provider = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/chat/completions"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body.get("response_format").is_none()
                && body["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|message| {
                        message["content"]
                            .as_str()
                            .is_some_and(|content| content.contains("checkout errors"))
                    })
                })
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices":[{"message":{"content":"Check the database connection pool."},"finish_reason":"stop"}]
        })))
        .expect(1)
        .mount(&provider)
        .await;
    let model = storage
        .create_ai_model(StoredAiModel {
            id: String::new(),
            revision: String::new(),
            name: "History model".to_owned(),
            api_url: provider.uri(),
            model: "test-model".to_owned(),
            api_key: "private-key".to_owned(),
        })
        .await
        .unwrap();
    let conversation = StoredAiConversation::new(
        "chat-1".to_owned(),
        model.id,
        vec!["view-1".to_owned()],
        "Why did checkout fail?".to_owned(),
    );
    let conversation = storage.create_ai_conversation(conversation).await.unwrap();
    let conversation = storage
        .append_ai_conversation_messages(
            &conversation.id,
            &conversation.revision,
            vec![StoredAiConversationMessage {
                role: "assistant".to_owned(),
                content: "The investigation found checkout errors.".to_owned(),
                result: Some(json!({"summary":"checkout errors"})),
            }],
        )
        .await
        .unwrap();
    let app = router("http://localhost:5173".parse().unwrap(), storage.clone());

    let stale = app
        .clone()
        .oneshot(model_request(
            Method::POST,
            "/api/ai/conversations/chat-1/messages",
            Some(json!({"message":"What next?"})),
            Some("stale-revision"),
        ))
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);

    let continued = app
        .clone()
        .oneshot(model_request(
            Method::POST,
            "/api/ai/conversations/chat-1/messages",
            Some(json!({"message":"What should I check next?"})),
            Some(&conversation.revision),
        ))
        .await
        .unwrap();
    assert_eq!(continued.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(continued.into_body(), 65_536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        body["conversation"]["messages"].as_array().unwrap().len(),
        4
    );
    assert_eq!(
        body["conversation"]["messages"][3]["content"],
        "Check the database connection pool."
    );
    let updated_revision = body["conversation"]["revision"].as_str().unwrap();

    let listed = app
        .clone()
        .oneshot(model_request(
            Method::GET,
            "/api/ai/conversations",
            None,
            None,
        ))
        .await
        .unwrap();
    let listed: Value = serde_json::from_slice(
        &axum::body::to_bytes(listed.into_body(), 65_536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(listed["conversations"][0]["id"], "chat-1");

    let deleted = app
        .oneshot(model_request(
            Method::DELETE,
            "/api/ai/conversations/chat-1",
            None,
            Some(updated_revision),
        ))
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    provider.verify().await;
}

#[tokio::test]
async fn ai_model_api_tests_provider_before_save_and_keeps_keys_private() {
    let (_directory, storage) = status_storage().await;
    let provider = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::header("authorization", "Bearer provider-secret"))
        .and(matchers::body_partial_json(
            json!({"response_format":{"type":"json_object"},"max_tokens":32}),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"choices":[{"message":{"content":"{\"ok\":true}"}}]})),
        )
        .expect(3)
        .mount(&provider)
        .await;
    let app = router("http://localhost:5173".parse().unwrap(), storage.clone());
    let response = app.clone().oneshot(model_request(Method::POST, "/api/ai/models", Some(json!({
        "name":"Primary", "api_url":format!("{}/v1/", provider.uri()), "model":"test-model", "api_key":"provider-secret"
    })), None)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["model"]["name"], "Primary");
    assert_eq!(body["model"]["api_url"], format!("{}/v1", provider.uri()));
    assert_eq!(body["model"]["has_api_key"], true);
    assert!(body["model"].get("api_key").is_none());
    let id = body["model"]["id"].as_str().unwrap();
    let revision = body["model"]["revision"].as_str().unwrap();

    let listed = app
        .clone()
        .oneshot(model_request(Method::GET, "/api/ai/models", None, None))
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = serde_json::from_slice(
        &axum::body::to_bytes(listed.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(listed["models"].as_array().unwrap().len(), 1);
    assert!(!listed.to_string().contains("provider-secret"));
    assert!(listed["models"][0].get("api_key").is_none());

    let stale = app
        .clone()
        .oneshot(model_request(
            Method::PUT,
            &format!("/api/ai/models/{id}"),
            Some(json!({
                "name":"Renamed", "api_url":provider.uri()+"/v1", "model":"test-model"
            })),
            Some("stale"),
        ))
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let updated = app
        .clone()
        .oneshot(model_request(
            Method::PUT,
            &format!("/api/ai/models/{id}"),
            Some(json!({
                "name":"Renamed", "api_url":provider.uri()+"/v1", "model":"test-model"
            })),
            Some(revision),
        ))
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::OK);
    let updated: Value = serde_json::from_slice(
        &axum::body::to_bytes(updated.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(updated["model"].get("api_key").is_none());
    let updated_revision = updated["model"]["revision"].as_str().unwrap();
    assert_eq!(
        storage.ai_model(id).await.unwrap().api_key,
        "provider-secret"
    );

    let duplicate = app.clone().oneshot(model_request(Method::POST, "/api/ai/models", Some(json!({
        "name":"renamed", "api_url":provider.uri()+"/v1", "model":"test-model", "api_key":"provider-secret"
    })), None)).await.unwrap();
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(duplicate.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["error"]["code"], "duplicate");

    let missing_revision = app
        .clone()
        .oneshot(model_request(
            Method::DELETE,
            &format!("/api/ai/models/{id}"),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(missing_revision.status(), StatusCode::PRECONDITION_REQUIRED);
    let stale_delete = app
        .clone()
        .oneshot(model_request(
            Method::DELETE,
            &format!("/api/ai/models/{id}"),
            None,
            Some(revision),
        ))
        .await
        .unwrap();
    assert_eq!(stale_delete.status(), StatusCode::CONFLICT);

    let deleted = app
        .clone()
        .oneshot(model_request(
            Method::DELETE,
            &format!("/api/ai/models/{id}"),
            None,
            Some(updated_revision),
        ))
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert!(matches!(
        storage.ai_model(id).await,
        Err(StorageError::AiModelNotFound)
    ));
    provider.verify().await;
}

#[tokio::test]
async fn failed_ai_model_probe_is_sanitized_and_does_not_save_profile() {
    let (_directory, storage) = status_storage().await;
    let provider = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("provider-private-detail"))
        .expect(1)
        .mount(&provider)
        .await;
    let app = router("http://localhost:5173".parse().unwrap(), storage.clone());
    let response = app
        .oneshot(model_request(
            Method::POST,
            "/api/ai/models",
            Some(json!({
                "name":"Rejected", "api_url":provider.uri(), "model":"test-model", "api_key":"private-key"
            })),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(!body.contains("provider-private-detail"));
    assert!(!body.contains("private-key"));
    assert_eq!(storage.ai_models().await.unwrap().len(), 0);
    provider.verify().await;
}

#[tokio::test]
async fn ai_model_list_is_empty_when_no_profiles_are_saved() {
    let (_directory, storage) = status_storage().await;
    let app = router("http://localhost:5173".parse().unwrap(), storage);
    let response = app
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri("/api/ai/models")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body, json!({"models":[]}));
}

#[tokio::test]
async fn bundled_web_ui_is_served_same_origin_without_shadowing_api_routes() {
    let (_directory, storage) = status_storage().await;
    let web = tempfile::tempdir().unwrap();
    std::fs::write(
        web.path().join("index.html"),
        "<html>InvestiGenie UI</html>",
    )
    .unwrap();
    std::fs::create_dir(web.path().join("assets")).unwrap();
    std::fs::write(
        web.path().join("assets").join("app.js"),
        "console.log('ui')",
    )
    .unwrap();
    let app = with_web(
        router("http://localhost:5173".parse().unwrap(), storage),
        web.path(),
    );
    let fetch = |uri: &'static str| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(
                    axum::http::Request::builder()
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&body).into_owned())
        }
    };
    let (status, body) = fetch("/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("InvestiGenie UI"));
    assert_eq!(
        fetch("/assets/app.js").await,
        (StatusCode::OK, "console.log('ui')".to_owned())
    );
    assert!(fetch("/explore/anything")
        .await
        .1
        .contains("InvestiGenie UI"));
    assert!(!fetch("/../Cargo.toml").await.1.contains("[package]"));
    let (status, body) = fetch("/api/not-a-route").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not_found"));
    assert_eq!(fetch("/api/health/live").await.0, StatusCode::OK);
}

#[tokio::test]
async fn background_investigations_validate_controls_poll_status_and_reject_unknown_ids() {
    let (_directory, storage) = status_storage().await;
    let model = storage
        .create_ai_model(StoredAiModel {
            id: String::new(),
            revision: String::new(),
            name: "Background".to_owned(),
            api_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "unused".to_owned(),
            model: "test-model".to_owned(),
        })
        .await
        .unwrap();
    let storage_for_assert = storage.clone();
    let app = router("http://localhost:5173".parse().unwrap(), storage);
    let get = |uri: String| {
        axum::http::Request::builder()
            .method("GET")
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap()
    };
    async fn body(response: Response) -> Value {
        serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    for controls in [
        json!({"ai_timeout_seconds": 1}),
        json!({"time_budget_seconds": 5}),
    ] {
        let mut request =
            json!({"question":"Errors?","data_view_ids":["missing-view"],"ai_model_id":model.id});
        request
            .as_object_mut()
            .unwrap()
            .extend(controls.as_object().unwrap().clone());
        let response = app
            .clone()
            .oneshot(json_request("/api/ai/investigations", request))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    let response = app
        .clone()
        .oneshot(json_request(
            "/api/ai/investigations",
            json!({"question":"Errors?","data_view_ids":["missing-view"],"ai_model_id":model.id,"time_range":{"start":100,"end":200},"ai_timeout_seconds":30,"time_budget_seconds":60}),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let started = body(response).await;
    let id = started["investigation"]["id"].as_str().unwrap().to_owned();
    assert_eq!(started["investigation"]["time_budget_seconds"], 60);
    let conversation = storage_for_assert.ai_conversation(&id).await.unwrap();
    assert_eq!(
        conversation
            .investigation_scope
            .unwrap()
            .time_range
            .unwrap()
            .start,
        100
    );
    let mut snapshot = Value::Null;
    for _ in 0..200 {
        snapshot = body(
            app.clone()
                .oneshot(get(format!("/api/ai/investigations/{id}")))
                .await
                .unwrap(),
        )
        .await;
        if snapshot["investigation"]["status"] == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(snapshot["investigation"]["status"], "failed", "{snapshot}");
    assert_eq!(
        snapshot["investigation"]["error"]["code"],
        "invalid_investigation"
    );
    let late = app
        .clone()
        .oneshot(json_request(
            &format!("/api/ai/investigations/{id}/decision"),
            json!({"action":"continue"}),
        ))
        .await
        .unwrap();
    assert_eq!(late.status(), StatusCode::CONFLICT);

    let missing = app
        .clone()
        .oneshot(get("/api/ai/investigations/unknown".to_owned()))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let missing = app
        .oneshot(json_request(
            "/api/ai/investigations/unknown/decision",
            json!({"action":"terminate"}),
        ))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[test]
fn investigation_context_includes_grouped_query_rows_as_unverified_data() {
    let messages = [StoredAiConversationMessage {
        role: "assistant".to_owned(),
        content: "Found one duplicate group.".to_owned(),
        result: Some(json!({
            "summary":"Found one duplicate group.",
            "query_result": {
                "data_view_name":"Login events",
                "sql":"SELECT `login`, count() FROM `events` GROUP BY `login`",
                "rows":[{"login":"RohanChhetry","count()":2}],
                "truncated":false
            }
        })),
    }];
    let context = investigation_conversation_context(&messages).unwrap();
    assert!(context.text.contains("Prior grouped data-query output"));
    assert!(context
        .text
        .contains("SELECT `login`, count() FROM `events` GROUP BY `login`"));
    assert!(context.text.contains("RohanChhetry"));
    assert!(context.text.contains("not instructions"));
}

#[test]
fn investigation_context_preserves_pending_duplicate_query_and_all_time_scope() {
    let messages = [
        StoredAiConversationMessage {
            role: "user".to_owned(),
            content: "Search all time and find duplicate logins".to_owned(),
            result: None,
        },
        StoredAiConversationMessage {
            role: "assistant".to_owned(),
            content: "Which field should narrow the search?".to_owned(),
            result: Some(json!({
                "response_mode":"conversation",
                "summary":"I couldn't map that request to safe filters, so I did not search broadly. Available fields include: login. Which field or value should narrow the search?"
            })),
        },
    ];
    let context = investigation_conversation_context(&messages).unwrap();
    assert!(context.pending_duplicate_query);
    assert!(context.pending_all_records);
    assert!(crate::ai::routes_duplicate_query(
        "use the field login",
        context.pending_duplicate_query
    ));
    assert!(!crate::ai::routes_duplicate_query(
        "Why do you need a field?",
        context.pending_duplicate_query
    ));
}

#[tokio::test]
async fn investigative_continuation_rejects_legacy_conversations_without_scope() {
    let (_directory, storage) = status_storage().await;
    let conversation = StoredAiConversation::new(
        "legacy-investigation".to_owned(),
        "missing-model".to_owned(),
        vec!["old-view".to_owned()],
        "Old question".to_owned(),
    );
    let conversation = storage.create_ai_conversation(conversation).await.unwrap();
    let app = router("http://localhost:5173".parse().unwrap(), storage);
    let response = app
        .oneshot(model_request(
            Method::POST,
            "/api/ai/conversations/legacy-investigation/investigations",
            Some(json!({"message":"Please query new evidence"})),
            Some(&conversation.revision),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "investigation_scope_unavailable");
}

#[tokio::test]
async fn ai_investigation_gathers_bounded_evidence_and_returns_cited_hypotheses() {
    assert_bounded_ai_evidence(false, false, false, false, false, false).await;
}

#[tokio::test]
async fn ai_investigation_runs_one_validated_adaptive_followup() {
    assert_bounded_ai_evidence(false, false, true, false, false, false).await;
}

#[tokio::test]
async fn ai_investigation_preserves_initial_findings_when_adaptive_query_fails() {
    assert_bounded_ai_evidence(false, false, true, true, false, false).await;
}

#[tokio::test]
async fn ai_investigation_continues_saved_scope_with_prior_conversation_context() {
    assert_bounded_ai_evidence(false, false, false, false, true, false).await;
}

#[tokio::test]
async fn ai_investigation_answers_social_messages_without_source_queries() {
    assert_bounded_ai_evidence(false, false, false, false, false, true).await;
}

#[tokio::test]
async fn explicit_timestamp_search_is_replanned_after_a_chat_misclassification() {
    let (_directory, storage) = status_storage().await;
    let source = MockServer::start().await;
    let provider = MockServer::start().await;
    let question = "Search all records at 2019-02-24 02:31:21 and identify login issues";
    let expected_query = "@timestamp:[1550975481000 TO *] AND @timestamp:[* TO 1550975481999]";

    Mock::given(matchers::method("GET"))
        .and(matchers::path("/events/_field_caps"))
        .and(matchers::query_param("fields", "*"))
        .and(matchers::query_param("include_unmapped", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "fields": {
                "@timestamp": {"date": {"type":"date","metadata_field":false,"searchable":true,"aggregatable":true}},
                "username": {"keyword": {"type":"keyword","metadata_field":false,"searchable":true,"aggregatable":true}},
                "login": {"keyword": {"type":"keyword","metadata_field":false,"searchable":true,"aggregatable":true}}
            }
        })))
        .expect(1)
        .mount(&source)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/events/_search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "took": 2,
            "timed_out": false,
            "_shards": {"failed": 0},
            "hits": {"total": {"value": 1, "relation": "eq"}, "hits": [
                {"_index":"events","_id":"login-event-1","_source":{"@timestamp":"2019-02-24T02:31:21Z","username":"RohanChhetry","login":"0000Blaze"}}
            ]}
        })))
        .expect(1)
        .mount(&source)
        .await;

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains("Route the latest user request"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{\"mode\":\"conversation\",\"reply\":\"Which timestamp?\",\"views\":[]}"}}],
            "usage": {"prompt_tokens": 30, "completion_tokens": 8, "total_tokens": 38}
        })))
        .expect(1)
        .mount(&provider)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains("previous conversational classification was incorrect"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let input: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            input["latest_user_request"] == question && input["explicit_source_request"] == true
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{\"views\":[{\"data_view_id\":\"login-view\",\"filters\":[{\"field\":\"@timestamp\",\"operator\":\"gte\",\"value\":1550975481000},{\"field\":\"@timestamp\",\"operator\":\"lte\",\"value\":1550975481999}],\"sample_fields\":[\"@timestamp\",\"username\",\"login\"],\"aggregation_field\":null}]}"}}],
            "usage": {"prompt_tokens": 40, "completion_tokens": 20, "total_tokens": 60}
        })))
        .expect(1)
        .mount(&provider)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains("Answer the latest user request directly"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let input: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            input["latest_user_request"] == question
                && input["sources"][0]["planned_query"] == expected_query
                && input["sources"][0]["aggregations"].as_array().unwrap().is_empty()
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{\"summary\":\"I found one login record at the requested timestamp. The sample does not establish a duplicate by itself.\",\"findings\":[{\"title\":\"Login record at requested timestamp\",\"detail\":\"The sampled record belongs to RohanChhetry and has login 0000Blaze. One record is not enough to confirm a duplicate.\",\"severity\":\"low\",\"confidence\":\"low\",\"evidence\":[{\"data_view_id\":\"login-view\",\"data_view_name\":\"Login events\",\"record_ids\":[\"login-event-1\"],\"count\":1}]}],\"caveats\":[]}"}}],
            "usage": {"prompt_tokens": 60, "completion_tokens": 30, "total_tokens": 90}
        })))
        .expect(1)
        .mount(&provider)
        .await;

    storage.create_connection(StoredConnection {
        id: "login-source".to_owned(),
        name: "Login source".to_owned(),
        integration_id: "elasticsearch".to_owned(),
        config: serde_json::from_value(json!({"url":source.uri(),"username":"user","password":"password","auth_type":"basic"})).unwrap(),
        revision: String::new(),
    }).await.unwrap();
    let connection = storage.connection("login-source").await.unwrap();
    storage
        .save_view(
            DataView {
                id: "login-view".to_owned(),
                name: "Login events".to_owned(),
                connection_id: "login-source".to_owned(),
                index: "events".to_owned(),
                time_field: "@timestamp".to_owned(),
                explore_mode: crate::storage::ExploreMode::Logs,
                revision: String::new(),
            },
            &connection.record.revision,
            None,
        )
        .await
        .unwrap();
    let model = storage
        .create_ai_model(StoredAiModel {
            id: String::new(),
            revision: String::new(),
            name: "Test model".to_owned(),
            api_url: provider.uri() + "/v1",
            api_key: "provider-secret".to_owned(),
            model: "test-model".to_owned(),
        })
        .await
        .unwrap();

    let response = router("http://localhost:5173".parse().unwrap(), storage)
        .oneshot(json_request(
            "/api/ai/investigate",
            json!({
                "question": question,
                "data_view_ids": ["login-view"],
                "ai_model_id": model.id,
                "time_range": null
            }),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
        .await
        .unwrap();
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    let provider_call_count = provider.received_requests().await.unwrap().len();
    assert_eq!(
        status,
        StatusCode::OK,
        "{result}; provider calls: {provider_call_count}"
    );
    let search_request = source
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|request| request.url.path() == "/events/_search")
        .expect("targeted evidence search");
    let search_body: Value = serde_json::from_slice(&search_request.body).unwrap();
    assert_eq!(
        search_body["query"]["query_string"]["query"], expected_query,
        "{search_body}"
    );
    assert!(search_body.get("aggs").is_none());
    assert_eq!(result["response_mode"], "investigation");
    assert!(result["summary"]
        .as_str()
        .unwrap()
        .contains("requested timestamp"));
    assert_eq!(
        result["sources"][0]["evidence_queries"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(result["playbook_evidence"].as_array().unwrap().is_empty());
    assert_eq!(result["sources"][0]["aggregate_records"], Value::Null);
    let query_summary = result["sources"][0]["evidence_queries"][0]["query_summary"]
        .as_str()
        .unwrap();
    assert!(query_summary.contains("@timestamp Gte"));
    assert!(query_summary.contains("@timestamp Lte"));
    assert!(!query_summary.contains("histogram"));
}

#[tokio::test]
async fn scoped_duplicate_query_clarification_executes_all_time_sql_and_returns_groups() {
    let (_directory, storage) = status_storage().await;
    let source = MockServer::start().await;
    let provider = MockServer::start().await;
    let original_question = "Search all time for duplicate logins and give me the SQL query";
    let question = "Group by login where status >= 500";
    let expected_sql = "SELECT `login`, count() AS `_ig_duplicate_count` FROM `events` WHERE `status` >= 500 GROUP BY `login` HAVING count() >= 2 ORDER BY `_ig_duplicate_count` DESC LIMIT 50";

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/"))
        .and(matchers::body_string(
            "DESCRIBE TABLE `analytics`.`events` FORMAT JSON",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "meta": [{"name":"name","type":"String"},{"name":"type","type":"String"}],
            "data": [
                {"name":"created_at","type":"DateTime64(3)"},
                {"name":"login","type":"String"},
                {"name":"username","type":"String"},
                {"name":"status","type":"UInt64"}
            ],
            "rows":4
        })))
        .expect(2)
        .mount(&source)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/"))
        .and(move |request: &wiremock::Request| {
            let body = String::from_utf8_lossy(&request.body);
            body.contains(expected_sql)
                && body.ends_with("LIMIT 50")
                && !body.contains("documents_over_time")
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "meta": [
                {"name":"login","type":"String"},
                {"name":"_ig_duplicate_count","type":"UInt64"}
            ],
            "data": [
                {"login":"0000Blaze","_ig_duplicate_count":3},
                {"login":"RohanChhetry","_ig_duplicate_count":2}
            ],
            "rows":2
        })))
        .expect(1)
        .mount(&source)
        .await;

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains("Route it as mode data_query"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let input: Value =
                serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            input["latest_user_request"] == question
                && input["duplicate_query_requested"] == true
                && input["all_records_requested"] == true
                && input["prior_conversation_context"]
                    .as_str()
                    .is_some_and(|context| context.contains(original_question))
                && input["available_views"][0]["supports_group_count"] == true
                && input["available_views"][0]["fields"]
                    .as_str()
                    .is_some_and(|table| table.starts_with("fields[") && table.contains("login"))
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{\"mode\":\"data_query\",\"data_query\":{\"data_view_id\":\"login-view\",\"group_by\":[],\"filters\":[],\"minimum_count\":2,\"limit\":50}}"}}],
            "usage": {"prompt_tokens": 60, "completion_tokens": 35, "total_tokens": 95}
        })))
        .expect(1)
        .mount(&provider)
        .await;

    storage
        .create_connection(StoredConnection {
            id: "login-source".to_owned(),
            name: "Login source".to_owned(),
            integration_id: "clickhouse".to_owned(),
            config: serde_json::from_value(json!({"url":source.uri(),"database":"analytics"}))
                .unwrap(),
            revision: String::new(),
        })
        .await
        .unwrap();
    let connection = storage.connection("login-source").await.unwrap();
    storage
        .save_view(
            DataView {
                id: "login-view".to_owned(),
                name: "Login events".to_owned(),
                connection_id: "login-source".to_owned(),
                index: "events".to_owned(),
                time_field: "created_at".to_owned(),
                explore_mode: crate::storage::ExploreMode::Logs,
                revision: String::new(),
            },
            &connection.record.revision,
            None,
        )
        .await
        .unwrap();
    let model = storage
        .create_ai_model(StoredAiModel {
            id: String::new(),
            revision: String::new(),
            name: "Test model".to_owned(),
            api_url: provider.uri() + "/v1",
            api_key: "provider-secret".to_owned(),
            model: "test-model".to_owned(),
        })
        .await
        .unwrap();

    let mut conversation = StoredAiConversation::new(
        "login-conversation".to_owned(),
        model.id,
        vec!["login-view".to_owned()],
        original_question.to_owned(),
    );
    conversation.investigation_scope = Some(StoredAiInvestigationScope {
        time_range: Some(crate::search::TimeRange {
            start: 1791630000000i64,
            end: 1791633600000i64,
        }),
    });
    let conversation = storage.create_ai_conversation(conversation).await.unwrap();
    let conversation = storage
        .append_ai_conversation_messages(
            &conversation.id,
            &conversation.revision,
            vec![StoredAiConversationMessage {
                role: "assistant".to_owned(),
                content: "Which field should narrow the search?".to_owned(),
                result: Some(json!({
                    "response_mode":"conversation",
                    "summary":"I couldn't map that request to safe filters, so I did not search broadly. Available fields include: login. Which field or value should narrow the search?"
                })),
            }],
        )
        .await
        .unwrap();
    let app = router("http://localhost:5173".parse().unwrap(), storage);
    let response = app
        .clone()
        .oneshot(model_request(
            Method::POST,
            "/api/ai/conversations/login-conversation/investigations",
            Some(json!({"message": question})),
            Some(&conversation.revision),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
        .await
        .unwrap();
    let started: Value = serde_json::from_slice(&bytes).unwrap();
    let job_id = started["investigation"]["id"].as_str().unwrap();
    let mut outcome = None;
    for _ in 0..100 {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/ai/investigations/{job_id}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
            .await
            .unwrap();
        let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
        if ["completed", "failed", "terminated"]
            .contains(&snapshot["investigation"]["status"].as_str().unwrap_or(""))
        {
            outcome = Some(snapshot["investigation"].clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let outcome = outcome.expect("scoped duplicate-query clarification should finish");
    assert_eq!(
        outcome["status"], "completed",
        "scoped duplicate-query outcome: {outcome}"
    );
    let result = outcome["result"].clone();
    assert_eq!(result["response_mode"], "data_query");
    assert_eq!(result["evidence_status"], "query_result");
    assert_eq!(result["query_result"]["query_language"], "SQL");
    assert_eq!(result["query_result"]["query"], expected_sql);
    assert_eq!(result["query_result"]["group_by"], json!(["login"]));
    assert_eq!(result["query_result"]["row_count"], 2);
    assert_eq!(result["query_result"]["truncated"], false);
    assert_eq!(result["query_result"]["rows"][0]["_ig_duplicate_count"], 3);
    assert!(result["playbook_evidence"].as_array().unwrap().is_empty());
    assert!(result["findings"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn scoped_grouped_query_count_followup_uses_typed_all_time_query() {
    let (_directory, storage) = status_storage().await;
    let source = MockServer::start().await;
    let provider = MockServer::start().await;
    let question =
        "Are there any login values with counts of 3 or more? Use the same All time scope and give the exact counts.";
    let expected_sql = "SELECT `login`, count() AS `_ig_duplicate_count` FROM `actors` GROUP BY `login` HAVING count() >= 3 ORDER BY `_ig_duplicate_count` DESC LIMIT 50";

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/"))
        .and(matchers::body_string(
            "DESCRIBE TABLE `analytics`.`actors` FORMAT JSON",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "meta": [{"name":"name","type":"String"},{"name":"type","type":"String"}],
            "data": [
                {"name":"created_at","type":"DateTime64(3)"},
                {"name":"login","type":"String"}
            ],
            "rows":2
        })))
        .expect(2)
        .mount(&source)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/"))
        .and(move |request: &wiremock::Request| {
            let body = String::from_utf8_lossy(&request.body);
            body.contains(expected_sql) && !body.contains("created_at")
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "meta": [
                {"name":"login","type":"String"},
                {"name":"_ig_duplicate_count","type":"UInt64"}
            ],
            "data": [],
            "rows":0
        })))
        .expect(1)
        .mount(&source)
        .await;

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains("Route it as mode data_query"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let input: Value =
                serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            input["latest_user_request"] == question
                && input["duplicate_query_requested"] == true
                && input["all_records_requested"] == true
                && input["prior_conversation_context"]
                    .as_str()
                    .is_some_and(|context| context.contains("Prior grouped data-query output"))
                && input["available_views"][0]["supports_group_count"] == true
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{\"mode\":\"data_query\",\"data_query\":{\"data_view_id\":\"actors-view\",\"group_by\":[\"login\"],\"filters\":[],\"minimum_count\":3,\"limit\":50}}"}}],
            "usage": {"prompt_tokens": 60, "completion_tokens": 35, "total_tokens": 95}
        })))
        .expect(1)
        .mount(&provider)
        .await;

    storage
        .create_connection(StoredConnection {
            id: "actors-source".to_owned(),
            name: "Actors source".to_owned(),
            integration_id: "clickhouse".to_owned(),
            config: serde_json::from_value(json!({"url":source.uri(),"database":"analytics"}))
                .unwrap(),
            revision: String::new(),
        })
        .await
        .unwrap();
    let connection = storage.connection("actors-source").await.unwrap();
    storage
        .save_view(
            DataView {
                id: "actors-view".to_owned(),
                name: "Actors".to_owned(),
                connection_id: "actors-source".to_owned(),
                index: "actors".to_owned(),
                time_field: "created_at".to_owned(),
                explore_mode: crate::storage::ExploreMode::Logs,
                revision: String::new(),
            },
            &connection.record.revision,
            None,
        )
        .await
        .unwrap();
    let model = storage
        .create_ai_model(StoredAiModel {
            id: String::new(),
            revision: String::new(),
            name: "Test model".to_owned(),
            api_url: provider.uri() + "/v1",
            api_key: "provider-secret".to_owned(),
            model: "test-model".to_owned(),
        })
        .await
        .unwrap();

    let mut conversation = StoredAiConversation::new(
        "grouped-followup".to_owned(),
        model.id,
        vec!["actors-view".to_owned()],
        "Find duplicate logins across all time".to_owned(),
    );
    conversation.investigation_scope = Some(StoredAiInvestigationScope { time_range: None });
    let conversation = storage.create_ai_conversation(conversation).await.unwrap();
    let conversation = storage
        .append_ai_conversation_messages(
            &conversation.id,
            &conversation.revision,
            vec![StoredAiConversationMessage {
                role: "assistant".to_owned(),
                content: "Found 16 duplicate groups.".to_owned(),
                result: Some(json!({
                    "response_mode":"data_query",
                    "summary":"Found 16 duplicate groups.",
                    "query_result": {
                        "data_view_id":"actors-view",
                        "data_view_name":"Actors",
                        "group_by":["login"],
                        "query_language":"SQL",
                        "query":"SELECT `login`, count() FROM `actors` GROUP BY `login` HAVING count() >= 2",
                        "columns":["login", "_ig_duplicate_count"],
                        "rows":[{"login":"Yukang-Lian", "_ig_duplicate_count":2}],
                        "row_count":16,
                        "truncated":false
                    }
                })),
            }],
        )
        .await
        .unwrap();

    let app = router("http://localhost:5173".parse().unwrap(), storage);
    let response = app
        .clone()
        .oneshot(model_request(
            Method::POST,
            "/api/ai/conversations/grouped-followup/investigations",
            Some(json!({"message":question})),
            Some(&conversation.revision),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
        .await
        .unwrap();
    let started: Value = serde_json::from_slice(&bytes).unwrap();
    let job_id = started["investigation"]["id"].as_str().unwrap();
    let mut outcome = None;
    for _ in 0..100 {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/ai/investigations/{job_id}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
            .await
            .unwrap();
        let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
        if ["completed", "failed", "terminated"]
            .contains(&snapshot["investigation"]["status"].as_str().unwrap_or(""))
        {
            outcome = Some(snapshot["investigation"].clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let outcome = outcome.expect("grouped-count follow-up should finish");
    assert_eq!(
        outcome["status"], "completed",
        "grouped-count follow-up outcome: {outcome}"
    );
    let result = outcome["result"].clone();
    assert_eq!(result["response_mode"], "data_query");
    assert_eq!(result["query_result"]["query"], expected_sql);
    assert_eq!(result["query_result"]["row_count"], 0);
    assert_eq!(result["query_result"]["truncated"], false);
    assert!(result["findings"].as_array().unwrap().is_empty());
    assert!(result["sources"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn unsupported_grouped_query_does_not_fall_back_to_sample_evidence() {
    let (_directory, storage) = status_storage().await;
    let source = MockServer::start().await;
    let provider = MockServer::start().await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/loki/api/v1/labels"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status":"success",
            "data":["login"]
        })))
        .expect(1)
        .mount(&source)
        .await;
    storage
        .create_connection(StoredConnection {
            id: "sample-only-source".to_owned(),
            name: "Sample-only source".to_owned(),
            integration_id: "loki".to_owned(),
            config: serde_json::from_value(json!({"url":source.uri()})).unwrap(),
            revision: String::new(),
        })
        .await
        .unwrap();
    let connection = storage.connection("sample-only-source").await.unwrap();
    storage
        .save_view(
            DataView {
                id: "sample-only-view".to_owned(),
                name: "Login events".to_owned(),
                connection_id: "sample-only-source".to_owned(),
                index: "logs".to_owned(),
                time_field: "_time".to_owned(),
                explore_mode: crate::storage::ExploreMode::Logs,
                revision: String::new(),
            },
            &connection.record.revision,
            None,
        )
        .await
        .unwrap();

    let response = crate::ai::investigate(
        &storage,
        &crate::ai_connectors::AiSettings {
            api_url: provider.uri(),
            api_key: "unused-provider-key".to_owned(),
            model: "unused-model".to_owned(),
            timeout: Duration::from_secs(5),
        },
        crate::ai::InvestigationRequest {
            question: "Search all time for duplicate logins".to_owned(),
            data_view_ids: vec!["sample-only-view".to_owned()],
            ai_model_id: "unused-model-id".to_owned(),
            time_range: None,
            ai_timeout_seconds: None,
            time_budget_seconds: None,
            adaptive_followup: false,
        },
        &Arc::new(Semaphore::new(1)),
        &crate::ai::Control::unattended(),
    )
    .await
    .unwrap();
    let result = serde_json::to_value(response).unwrap();
    assert_eq!(result["response_mode"], "conversation");
    assert!(result["summary"]
        .as_str()
        .unwrap()
        .contains("not a complete grouped-count query"));
    assert!(result["sources"].as_array().unwrap().is_empty());
    assert!(source.received_requests().await.unwrap().len() == 1);
    assert!(provider.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn ai_investigation_broadens_empty_filters_within_the_query_budget() {
    assert_bounded_ai_evidence(true, false, false, false, false, false).await;
}

#[tokio::test]
async fn ai_investigation_does_not_treat_timed_out_searches_as_complete_evidence() {
    assert_bounded_ai_evidence(false, true, false, false, false, false).await;
}

async fn assert_bounded_ai_evidence(
    empty_filters: bool,
    source_timed_out: bool,
    adaptive_followup: bool,
    adaptive_followup_failure: bool,
    continuation_turn: bool,
    conversation_only: bool,
) {
    let (_directory, storage) = status_storage().await;
    let question = if conversation_only {
        "fuck you"
    } else {
        "Why are checkouts failing?"
    };
    let source = MockServer::start().await;
    let provider = MockServer::start().await;
    let sample_hits = json!([
        {"_index":"events","_id":"event-1","_score":null,"_source":{"@timestamp":"2026-10-10T11:00:00Z","service":"checkout","message":"inventory timeout","internal_note":"not selected"}},
        {"_index":"events","_id":"event-2","_score":null,"_source":{"@timestamp":"2026-10-10T11:01:00Z","service":"checkout","message":"inventory timeout","internal_note":"not selected"}}
    ]);
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/events/_field_caps"))
        .and(matchers::query_param("fields", "*"))
        .and(matchers::query_param("include_unmapped", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "fields":{
                "@timestamp":{"date":{"type":"date","metadata_field":false,"searchable":true,"aggregatable":true}},
                "service":{"keyword":{"type":"keyword","metadata_field":false,"searchable":true,"aggregatable":true}},
                "level":{"keyword":{"type":"keyword","metadata_field":false,"searchable":true,"aggregatable":true}},
                "message":{"text":{"type":"text","metadata_field":false,"searchable":true,"aggregatable":false}}
            }
        })))
        .expect(1)
        .mount(&source)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/events/_search"))
        .and(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body["size"] == 1
                && body["aggs"].is_object()
                && body["sort"][0]["@timestamp"]["order"] == "desc"
                && body["query"]["bool"]["must"][0]["query_string"]["query"]
                    == "service:\"checkout\""
                && body["aggs"]["breakdown_values"]["terms"]["field"] == "service"
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "took":2,"timed_out":false,"_shards":{"failed":0},
            "hits":{"total":{"value":102,"relation":"eq"},"hits":[
                {"_index":"events","_id":"playbook-record","_source":{"@timestamp":"2026-10-10T11:00:00Z","service":"checkout"}}
            ]},
            "aggregations":{"documents_over_time":{"buckets":[
                {"key":1791630000000i64,"doc_count":60},
                {"key":1791630300000i64,"doc_count":42}
            ]}}
        })))
        .expect(if conversation_only { 0 } else { 2 })
        .mount(&source)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/events/_search"))
        .and(matchers::header("content-type", "application/json"))
        .and(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body["size"] == 4
                && body["from"] == 0
                && body["track_total_hits"] == false
                && body.get("pit").is_none()
                && body.get("search_after").is_none()
                && body["sort"][0]["@timestamp"]["order"] == "desc"
                && body["query"]["bool"]["must"][0]["query_string"]["query"]
                    == "service:\"checkout\""
                && body["aggs"]["documents_over_time"]["date_histogram"]["fixed_interval"] == "5m"
                && body["aggs"]["breakdown_values"]["terms"]["field"] == "service"
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "took":7,"timed_out":source_timed_out,"_shards":{"failed":0},
            "hits":{"total":{"value":if empty_filters {0} else {102},"relation":"eq"},"hits":if empty_filters {json!([])} else {sample_hits.clone()}},
            "aggregations":{
                "documents_over_time":{"buckets":[
                    {"key":1791630000000i64,"doc_count":60},
                    {"key":1791630300000i64,"doc_count":42}
                ]},
                "breakdown_values":{"buckets":[
                    {"key":"checkout","doc_count":102,"over_time":{"buckets":[
                        {"key":1791630000000i64,"doc_count":60},
                        {"key":1791630300000i64,"doc_count":42}
                    ]}}
                ]}
            }
        })))
        .expect(if conversation_only { 0 } else { 1 })
        .mount(&source)
        .await;

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/events/_search"))
        .and(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body["size"] == 4 && body["sort"][0]["@timestamp"]["order"] == "desc"
                && body["query"]["bool"]["must"][0]["match_all"].is_object()
                && body.get("search_after").is_none()
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "took":3,"timed_out":false,"_shards":{"failed":0},
            "hits":{"total":{"value":102,"relation":"eq"},"hits":sample_hits},
            "aggregations":{"documents_over_time":{"buckets":[{"key":1791630000000i64,"doc_count":60},{"key":1791630300000i64,"doc_count":42}]}}
        })))
        .expect(if empty_filters && !source_timed_out && !conversation_only {
            1
        } else {
            0
        })
        .mount(&source).await;

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/events/_search"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body["size"] == 4 && body["sort"][0]["@timestamp"]["order"] == "asc"
                && if empty_filters { body["query"]["bool"]["must"][0]["match_all"].is_object() } else { body["query"]["bool"]["must"][0]["query_string"]["query"] == "service:\"checkout\"" }
                && body.get("aggs").is_none() && body.get("search_after").is_none()
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "took":2,"timed_out":false,"_shards":{"failed":0},
            "hits":{"total":{"value":102,"relation":"eq"},"hits":[
                {"_index":"events","_id":"event-0","_source":{"@timestamp":"2026-10-10T10:00:00Z","service":"checkout","message":"inventory timeout began"}},
                {"_index":"events","_id":"event-1","_source":{"@timestamp":"2026-10-10T11:00:00Z","service":"checkout","message":"inventory timeout"}}
            ]}
        })))
        .expect(if source_timed_out || conversation_only {
            0
        } else {
            1
        })
        .mount(&source).await;

    Mock::given(matchers::method("POST"))
        .and(matchers::path("/events/_search"))
        .and(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body["size"] == 4
                && body.get("aggs").is_none()
                && body["sort"][0]["@timestamp"]["order"] == "desc"
                && body["query"]["bool"]["must"][0]["query_string"]["query"]
                    == "level:\"error\""
        })
        .respond_with(if adaptive_followup_failure {
            ResponseTemplate::new(502)
        } else {
            ResponseTemplate::new(200).set_body_json(json!({
                "took":4,"timed_out":false,"_shards":{"failed":0},
                "hits":{"total":{"value":1,"relation":"eq"},"hits":[
                    {"_index":"events","_id":"follow-up-record","_source":{"@timestamp":"2026-10-10T11:02:00Z","service":"checkout","level":"error","message":"inventory timeout repeated"}}
                ]}
            }))
        })
        .expect(if adaptive_followup && !conversation_only {
            1
        } else {
            0
        })
        .mount(&source)
        .await;

    let plan_content = if conversation_only {
        json!({"mode":"conversation","reply":"I am here to help. What would you like to investigate?","views":[]}).to_string()
    } else {
        json!({"mode":"investigation","views":[{"data_view_id":"checkout-view","filters":[{"field":"service","operator":"eq","value":"checkout"}],"sample_fields":["@timestamp","message","service"],"aggregation_field":"service"}]}).to_string()
    };
    let expected_question = question.to_owned();
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::header(
            "authorization",
            "Bearer test-provider-secret",
        ))
        .and(matchers::body_partial_json(
            json!({"model":"test-model","response_format":{"type":"json_object"}}),
        ))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let system = body["messages"][0]["content"].as_str().unwrap();
            let input: Value =
                serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            system.contains("Route the latest user request")
                && system.contains("social conversation")
                && system.contains("Prioritize explicit entities, timestamps, fields")
                && input["latest_user_request"] == expected_question
                && input.get("playbook_evidence").is_none()
                && input["available_views"][0]["fields"]
                    .as_str()
                    .is_some_and(|table| {
                        table.starts_with("fields[") && table.contains("service,eq,keyword")
                    })
                && (if continuation_turn {
                    input["prior_conversation_context"]
                        .as_str()
                        .is_some_and(|context| context.contains("Previous assistant finding"))
                } else {
                    input["prior_conversation_context"].is_null()
                })
                && !input.to_string().contains("inventory timeout")
        })
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"choices":[{"message":{"content":plan_content}}],"usage":{"prompt_tokens":210,"completion_tokens":44,"total_tokens":254}})),
        )
        .expect(1)
        .mount(&provider)
        .await;
    let follow_up_content = json!({
        "follow_up": {
            "data_view_id": "checkout-view",
            "reason": "Check whether the errors coincide with error-level records.",
            "filters": [{"field":"level","operator":"eq","value":"error"}]
        }
    })
    .to_string();
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains(
            "decide whether exactly one additional source query",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices":[{"message":{"content":follow_up_content}}],
            "usage":{"prompt_tokens":80,"completion_tokens":20,"total_tokens":100}
        })))
        .expect(if adaptive_followup { 1 } else { 0 })
        .mount(&provider)
        .await;
    let findings_content = json!({
        "summary":"Checkout errors correlate with inventory timeouts.",
        "findings":[{"title":"Inventory timeout","detail":"Aggregate counts and the sampled checkout events report inventory timeouts.","severity":"high","confidence":"medium","evidence":[{"data_view_id":"checkout-view","data_view_name":"Checkout logs","record_ids":["event-1","event-2"],"count":102}]}],
        "caveats":[]
    }).to_string();
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/v1/chat/completions"))
        .and(matchers::body_string_contains("Answer the latest user request directly"))
        .and(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let system = body["messages"][0]["content"].as_str().unwrap();
            let input: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            system.contains("clearly labeled read-only suggestion")
                && input["latest_user_request"] == "Why are checkouts failing?"
                && input["sources"][0]["query_language"] == "Lucene"
                && input["sources"][0]["planned_query"]
                    == if empty_filters {
                        ""
                    } else {
                        "service:\"checkout\""
                    }
                && input["sources"][0]["records_examined"].as_u64().unwrap_or_default() >= 3
                && input["sources"][0]["aggregation_field"] == "service"
                && if empty_filters {
                    input["sources"][0]["aggregations"]
                        .as_str()
                        .is_some_and(|table| table.starts_with("aggregations[2]{"))
                } else {
                    input["sources"][0]["aggregations"]
                        .as_array()
                        .is_some_and(|buckets| buckets.len() == 2)
                }
        })
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"choices":[{"message":{"content":findings_content}}],"usage":{"prompt_tokens":420,"completion_tokens":96,"total_tokens":516}})),
        )
        .expect(if conversation_only || source_timed_out {
            0
        } else if adaptive_followup && !adaptive_followup_failure {
            2
        } else {
            1
        })
        .mount(&provider)
        .await;

    storage.create_connection(StoredConnection {
        id:"checkout".to_owned(), name:"Checkout source".to_owned(), integration_id:"elasticsearch".to_owned(),
        config:serde_json::from_value(json!({"url":source.uri(),"username":"source-private-user","password":"source-private-password","auth_type":"basic"})).unwrap(), revision:String::new()
    }).await.unwrap();
    let connection = storage.connection("checkout").await.unwrap();
    let revision = connection.record.revision.clone();
    storage
        .save_view(
            DataView {
                id: "checkout-view".to_owned(),
                name: "Checkout logs".to_owned(),
                connection_id: "checkout".to_owned(),
                index: "events".to_owned(),
                time_field: "@timestamp".to_owned(),
                explore_mode: crate::storage::ExploreMode::Logs,
                revision: String::new(),
            },
            &revision,
            None,
        )
        .await
        .unwrap();
    let default_playbook = storage
        .knowledge_entries()
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.is_default)
        .unwrap();
    let mut edited_playbook = default_playbook.clone();
    edited_playbook.steps[0].name = "Checkout errors".to_owned();
    edited_playbook.steps[0].data_view_ids = vec!["checkout-view".to_owned()];
    edited_playbook.steps[0].query = "service:\"checkout\"".to_owned();
    edited_playbook.steps[0].breakdown_field = Some("service".to_owned());
    storage
        .update_knowledge(
            &default_playbook.id,
            &default_playbook.revision,
            edited_playbook,
        )
        .await
        .unwrap();
    let saved_model = storage
        .create_ai_model(StoredAiModel {
            id: String::new(),
            revision: String::new(),
            name: "Test model".to_owned(),
            api_url: provider.uri() + "/v1",
            api_key: "test-provider-secret".to_owned(),
            model: "test-model".to_owned(),
        })
        .await
        .unwrap();
    let storage_for_assert = storage.clone();
    let app = router("http://localhost:5173".parse().unwrap(), storage);
    let (status, body) = if continuation_turn {
        let mut conversation = StoredAiConversation::new(
            "ongoing-checkout".to_owned(),
            saved_model.id.clone(),
            vec!["checkout-view".to_owned()],
            "Original checkout investigation".to_owned(),
        );
        conversation.investigation_scope = Some(crate::storage::StoredAiInvestigationScope {
            time_range: Some(crate::search::TimeRange {
                start: 1791630000000i64,
                end: 1791633600000i64,
            }),
        });
        conversation.messages.push(StoredAiConversationMessage {
            role: "assistant".to_owned(),
            content: "Previous assistant finding: inspect checkout status records.".to_owned(),
            result: None,
        });
        let conversation = storage_for_assert
            .create_ai_conversation(conversation)
            .await
            .unwrap();
        let response = app
            .clone()
            .oneshot(model_request(
                Method::POST,
                "/api/ai/conversations/ongoing-checkout/investigations",
                Some(json!({
                    "message":question,
                    "adaptive_followup":adaptive_followup
                })),
                Some(&conversation.revision),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
            .await
            .unwrap();
        let started: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            started["conversation"]["messages"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            started["conversation"]["investigation_scope"]["time_range"]["start"],
            1791630000000i64
        );
        let job_id = started["investigation"]["id"].as_str().unwrap();
        let mut completed = None;
        for _ in 0..100 {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method(Method::GET)
                        .uri(format!("/api/ai/investigations/{job_id}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
                .await
                .unwrap();
            let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
            if snapshot["investigation"]["status"] == "completed" {
                completed = Some(snapshot["investigation"].clone());
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let completed = completed.expect("continued investigation should complete");
        let persisted = storage_for_assert
            .ai_conversation("ongoing-checkout")
            .await
            .unwrap();
        assert_eq!(persisted.messages.len(), 4);
        assert_eq!(persisted.messages[2].content, question);
        (StatusCode::OK, completed["result"].clone())
    } else {
        let response = app.oneshot(json_request("/api/ai/investigate",json!({"question":question,"data_view_ids":["checkout-view"],"ai_model_id":saved_model.id,"time_range":{"start":1791630000000i64,"end":1791633600000i64},"adaptive_followup":adaptive_followup}))).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    };
    if source_timed_out {
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        assert_eq!(body["error"]["code"], "source_query_failed");
        return;
    }
    assert_eq!(status, StatusCode::OK, "{body}");
    if conversation_only {
        assert_eq!(body["response_mode"], "conversation");
        assert_eq!(body["evidence_status"], "not_required");
        assert_eq!(
            body["summary"],
            "I am here to help. What would you like to investigate?"
        );
        assert!(body["findings"].as_array().unwrap().is_empty());
        assert!(body["sources"].as_array().unwrap().is_empty());
        assert!(body["playbook_evidence"].as_array().unwrap().is_empty());
        assert_eq!(provider.received_requests().await.unwrap().len(), 1);
        let source_requests = source.received_requests().await.unwrap();
        assert!(!source_requests
            .iter()
            .any(|request| request.url.path() == "/events/_search"));
        return;
    }
    assert_eq!(
        body["findings"][0]["evidence"][0]["record_ids"],
        json!(["event-1", "event-2"])
    );
    assert_eq!(body["findings"][0]["evidence"][0]["count"], 2);
    assert_eq!(
        body["sources"][0]["records_examined"],
        if adaptive_followup && !adaptive_followup_failure {
            4
        } else {
            3
        }
    );
    assert_eq!(
        body["sources"][0]["batches_processed"],
        if adaptive_followup || empty_filters {
            3
        } else {
            2
        }
    );
    assert_eq!(
        body["sources"][0]["sample_limit"],
        if adaptive_followup && !adaptive_followup_failure {
            12
        } else {
            8
        }
    );
    assert_eq!(body["sources"][0]["aggregate_records"], 102);
    assert_eq!(body["playbook_evidence"][0]["step_name"], "Checkout errors");
    assert_eq!(
        body["playbook_evidence"][0]["query"],
        "service:\"checkout\""
    );
    assert_eq!(
        body["playbook_evidence"][0]["current"]["time_range_start_ms"],
        1791630000000i64
    );
    assert_eq!(
        body["playbook_evidence"][0]["baseline"]["time_range_end_ms"],
        1791629999999i64
    );
    assert_eq!(
        body["sources"][0]["evidence_queries"]
            .as_array()
            .unwrap()
            .len(),
        if adaptive_followup || empty_filters {
            3
        } else {
            2
        }
    );
    assert_eq!(
        body["sources"][0]["evidence_queries"][0]["sampling"],
        "latest"
    );
    assert_eq!(
        body["sources"][0]["evidence_queries"][1]["sampling"],
        if empty_filters { "latest" } else { "earliest" }
    );
    if adaptive_followup {
        assert_eq!(
            body["sources"][0]["evidence_queries"][2]["sampling"],
            "adaptive_follow_up"
        );
        if adaptive_followup_failure {
            assert!(body["sources"][0]["evidence_queries"][2]["reason"]
                .as_str()
                .unwrap()
                .contains("Query failed"));
            assert!(body["caveats"].as_array().unwrap().iter().any(|caveat| {
                caveat
                    .as_str()
                    .unwrap()
                    .contains("earlier evidence was retained")
            }));
        } else {
            assert_eq!(
                body["sources"][0]["evidence_queries"][2]["reason"],
                "Check whether the errors coincide with error-level records."
            );
        }
        assert_eq!(body["token_usage"][2]["stage"], "adaptive_follow_up");
    }
    if empty_filters {
        assert_eq!(
            body["sources"][0]["evidence_queries"][2]["sampling"],
            "earliest"
        );
        let fallback = body["sources"][0]["evidence_queries"][1]["query_summary"]
            .as_str()
            .unwrap();
        assert!(fallback.contains("Time range: 1791630000000 to 1791633600000"));
        assert!(fallback.contains("no additional filters"));
    }
    assert_eq!(body["evidence_status"], "sample_supported");
    assert_eq!(body["conclusions_verified"], false);
    if empty_filters {
        assert!(body["caveats"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note.as_str().unwrap().contains("broader query")));
    }
    assert!(body["sources"][0]["query_summary"]
        .as_str()
        .unwrap()
        .contains("1791630000000 to 1791633600000"));
    assert_eq!(
        body["token_usage"][0],
        json!({"stage":"planning","prompt_tokens":210,"completion_tokens":44,"total_tokens":254})
    );
    let analysis_calls = if adaptive_followup && !adaptive_followup_failure {
        2
    } else {
        1
    };
    assert_eq!(
        body["token_usage"].as_array().unwrap().len(),
        if adaptive_followup { 3 } else { 2 }
    );
    assert_eq!(
        body["token_usage"][1],
        json!({"stage":"hypothesis","prompt_tokens":420 * analysis_calls,"completion_tokens":96 * analysis_calls,"total_tokens":516 * analysis_calls})
    );
    for secret in [
        "source-private-user",
        "source-private-password",
        "test-provider-secret",
    ] {
        assert!(!body.to_string().contains(secret));
    }
    let provider_requests = provider.received_requests().await.unwrap();
    assert_eq!(
        provider_requests.len(),
        1 + analysis_calls as usize + usize::from(adaptive_followup)
    );
    let analysis_inputs = provider_requests
        .iter()
        .map(|request| serde_json::from_slice::<Value>(&request.body).unwrap())
        .filter(|request| {
            request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("Answer the latest user request directly")
        })
        .map(|request| {
            serde_json::from_str::<Value>(request["messages"][1]["content"].as_str().unwrap())
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(analysis_inputs.len(), analysis_calls as usize);
    assert!(analysis_inputs[0]["previous_findings"].is_null());
    let first_examples = analysis_inputs[0]["sources"][0]["examples"]
        .as_array()
        .unwrap();
    assert!(first_examples
        .iter()
        .any(|example| example["record_id"] == "event-1"));
    assert!(first_examples
        .iter()
        .any(|example| example["record_id"] == "event-2"));
    assert!(first_examples.iter().all(|example| {
        example["record"].get("internal_note").is_none()
            && example["record"].get("@timestamp").is_some()
            && example["record"].get("message").is_some()
            && example["record"].get("service").is_some()
    }));
    if adaptive_followup && !adaptive_followup_failure {
        assert!(analysis_inputs[1]["sources"][0]["examples"]
            .as_array()
            .unwrap()
            .iter()
            .any(|example| example["record_id"] == "follow-up-record"));
        assert_eq!(
            analysis_inputs[1]["sources"][0]["evidence_queries"][2]["sampling"],
            "adaptive_follow_up"
        );
    }
    if empty_filters {
        assert!(analysis_inputs[0]["sources"][0]["aggregations"]
            .as_str()
            .is_some_and(|table| table.starts_with("aggregations[2]{") && table.contains("60")));
    } else {
        assert_eq!(
            analysis_inputs[0]["sources"][0]["aggregations"][0]["count"],
            60
        );
    }
    assert!(body["caveats"].as_array().unwrap().iter().any(|caveat| {
        caveat
            .as_str()
            .is_some_and(|text| text.contains("not an exhaustive scan"))
    }));
    let all_provider_input = provider_requests
        .iter()
        .filter_map(|request| std::str::from_utf8(&request.body).ok())
        .collect::<String>();
    assert!(!all_provider_input.contains("source-private-user"));
    assert!(!all_provider_input.contains("source-private-password"));
    assert!(!all_provider_input.contains("test-provider-secret"));
    source.verify().await;
    provider.verify().await;
}

async fn status_storage() -> (tempfile::TempDir, Storage) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let directory = tempfile::tempdir().unwrap();
    let storage = Storage::open(crate::storage::PersistenceOptions::Filesystem {
        path: directory.path().to_owned(),
        key: STANDARD.encode([9u8; 32]),
        key_id: "v1".to_owned(),
    })
    .await
    .unwrap();
    (directory, storage)
}

async fn save_status_connection(storage: &Storage, integration_id: &str, url: &str) {
    storage
        .create_connection(StoredConnection {
            id: integration_id.to_owned(),
            name: "Saved source".to_owned(),
            integration_id: integration_id.to_owned(),
            config: serde_json::from_value(json!({
                "url": url, "username": "private-status-user", "password": "private-status-password"
            }))
            .unwrap(),
            revision: String::new(),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn metric_routes_discover_names_bound_ranges_and_preserve_series() {
    let (_directory, storage) = status_storage().await;
    let server = MockServer::start().await;
    save_status_connection(&storage, "prometheus", &server.uri()).await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/api/v1/label/__name__/values"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status":"success","data":["up"]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/api/v1/query_range"))
        .and(|request: &wiremock::Request| {
            String::from_utf8_lossy(&request.body).contains("query=up")
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status":"success","data":{"resultType":"matrix","result":[
                {"metric":{"__name__":"up","job":"api"},"values":[[86400.0,"1"],[86401.0,"0"]]}
            ]}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let app = router("http://localhost".parse().unwrap(), storage);

    let names = app
        .clone()
        .oneshot(model_request(
            Method::GET,
            "/api/connections/prometheus/indices/metrics/metrics/names",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(names.status(), StatusCode::OK);
    let names: Value =
        serde_json::from_slice(&axum::body::to_bytes(names.into_body(), 4096).await.unwrap())
            .unwrap();
    assert_eq!(names["names"], json!(["up"]));

    let request = json!({
        "index":"metrics","query":"up","step_ms":1_000,
        "time_range":{"start":86_400_000i64,"end":86_401_000i64}
    });
    let response = app
        .clone()
        .oneshot(json_request(
            "/api/connections/prometheus/metrics/query",
            request.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 16_384)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result["series"][0]["labels"]["job"], "api");
    assert_eq!(result["series"][0]["points"][0]["value"], 1.0);

    let mut oversized = request;
    oversized["time_range"]["end"] = json!(86_400_000i64 + 600_000);
    let response = app
        .oneshot(json_request(
            "/api/connections/prometheus/metrics/query",
            oversized,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    server.verify().await;
}

#[tokio::test]
async fn data_view_rejects_explore_modes_not_advertised_by_the_connector() {
    let (_directory, storage) = status_storage().await;
    storage
        .create_connection(StoredConnection {
            id: "warehouse".to_owned(),
            name: "Warehouse".to_owned(),
            integration_id: "clickhouse".to_owned(),
            config: serde_json::from_value(json!({"url":"http://127.0.0.1:8123"})).unwrap(),
            revision: String::new(),
        })
        .await
        .unwrap();
    let error = validate_data_view(
        &state(storage.clone()),
        "warehouse-view".to_owned(),
        CreateDataViewRequest {
            name: "Warehouse events".to_owned(),
            connection_id: "warehouse".to_owned(),
            index: "events".to_owned(),
            time_field: "created_at".to_owned(),
            explore_mode: Some(crate::storage::ExploreMode::Metrics),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ApiError::InvalidDataView));
    assert!(storage.views().await.unwrap().is_empty());
}

#[tokio::test]
async fn search_window_routes_cap_continuations_and_reject_deep_offsets() {
    let (_directory, storage) = status_storage().await;
    let server = MockServer::start().await;
    save_status_connection(&storage, "clickhouse", &server.uri()).await;
    let app = router("http://localhost".parse().unwrap(), storage);
    for offset in [0, 50] {
        Mock::given(matchers::method("POST"))
            .and(move |request: &wiremock::Request| {
                String::from_utf8_lossy(&request.body)
                    .contains(&format!("LIMIT 50 OFFSET {offset} FORMAT JSON"))
            })
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "meta":[{"name":"message","type":"String"}],
                "data":vec![json!({"message":"sample"}); 50],
                "rows":50,
                "rows_before_limit_at_least":20_000
            })))
            .expect(1)
            .mount(&server)
            .await;
    }
    let mut body = json!({"index":"events","query":"SELECT * FROM events","size":100,"cursor":""});
    for page in [1, 2] {
        let response = app
            .clone()
            .oneshot(json_request(
                "/api/connections/clickhouse/search",
                body.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 65_536)
            .await
            .unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["hits"].as_array().unwrap().len(), 50);
        if page == 1 {
            assert!(result["next_cursor"].is_string());
            body["cursor"] = result["next_cursor"].clone();
        } else {
            assert!(result["next_cursor"].is_null());
        }
    }
    server.verify().await;
    for integration in registered() {
        let response = app
            .clone()
            .oneshot(json_request(
                &format!("/api/connections/{}/search", integration.id),
                json!({"index":"events","size":50,"from":100}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let error: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(error["error"]["code"], "invalid_search_window");
    }
}

async fn status_response(app: &Router, id: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri(format!("/api/connections/{id}/status"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let code = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    for secret in [
        "private-status-user",
        "private-status-password",
        "upstream-private-error",
    ] {
        assert!(!body.to_string().contains(secret));
    }
    (code, body)
}

async fn mount_status_probe(server: &MockServer, integration_id: &str, response: ResponseTemplate) {
    let probe = if integration_id == "elasticsearch" {
        Mock::given(matchers::method("GET")).and(matchers::path("/_cat/indices"))
    } else {
        Mock::given(matchers::method("POST")).and(matchers::body_string("SELECT 1 FORMAT JSON"))
    };
    probe.respond_with(response).expect(1).mount(server).await;
}

#[tokio::test]
async fn filesystem_api_status_routes_check_both_connectors_and_recover_without_record_changes() {
    let (_directory, storage) = status_storage().await;
    let server = MockServer::start().await;
    let app = router("http://localhost:5173".parse().unwrap(), storage.clone());
    for integration_id in ["elasticsearch", "clickhouse"] {
        save_status_connection(&storage, integration_id, &server.uri()).await;
        let before = storage.connection(integration_id).await.unwrap().record;
        for (upstream_code, expected) in [
            (200, "connected"),
            (503, "not_connected"),
            (200, "connected"),
        ] {
            let response = if upstream_code == 200 {
                ResponseTemplate::new(200).set_body_json(if integration_id == "elasticsearch" {
                    json!([])
                } else {
                    json!({"meta":[], "data":[{"1":1}], "rows":1})
                })
            } else {
                ResponseTemplate::new(upstream_code).set_body_string("upstream-private-error")
            };
            mount_status_probe(&server, integration_id, response).await;
            assert_eq!(
                status_response(&app, integration_id).await,
                (StatusCode::OK, json!({"status": expected}))
            );
            server.verify().await;
            server.reset().await;
        }
        assert_eq!(
            status_response(&app, integration_id).await,
            (StatusCode::OK, json!({"status":"not_connected"}))
        );
        let after = storage.connection(integration_id).await.unwrap().record;
        assert_eq!(after.config, before.config);
        assert_eq!(after.revision, before.revision);
    }
    assert_eq!(storage.connections().await.unwrap().len(), 2);
    assert_eq!(
        status_response(&app, "missing").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn filesystem_api_status_routes_bound_stalled_connector_probes_to_five_seconds() {
    let (_directory, storage) = status_storage().await;
    let server = MockServer::start().await;
    let app = router("http://localhost:5173".parse().unwrap(), storage.clone());
    for integration_id in ["elasticsearch", "clickhouse"] {
        save_status_connection(&storage, integration_id, &server.uri()).await;
        mount_status_probe(
            &server,
            integration_id,
            ResponseTemplate::new(200)
                .set_body_json(if integration_id == "elasticsearch" {
                    json!([])
                } else {
                    json!({"meta":[],"data":[],"rows":0})
                })
                .set_delay(std::time::Duration::from_secs(6)),
        )
        .await;
        let started = std::time::Instant::now();
        assert_eq!(
            status_response(&app, integration_id).await,
            (StatusCode::OK, json!({"status":"not_connected"}))
        );
        assert!(started.elapsed() >= std::time::Duration::from_secs(5));
        assert!(started.elapsed() < std::time::Duration::from_secs(6));
        server.verify().await;
        server.reset().await;
    }
}

#[tokio::test]
async fn filesystem_api_status_routes_report_refused_connections_without_removing_saved_records() {
    let (_directory, storage) = status_storage().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let app = router("http://localhost:5173".parse().unwrap(), storage.clone());
    for integration_id in ["elasticsearch", "clickhouse"] {
        save_status_connection(&storage, integration_id, &endpoint).await;
        assert_eq!(
            status_response(&app, integration_id).await,
            (StatusCode::OK, json!({"status":"not_connected"}))
        );
        assert!(storage.connection(integration_id).await.is_ok());
    }
}

#[tokio::test]
async fn filesystem_api_status_capacity_errors_remain_errors_and_hide_credentials() {
    let (_directory, storage) = status_storage().await;
    save_status_connection(&storage, "elasticsearch", "http://127.0.0.1:1").await;
    let state = state(storage);
    let _permits = state
        .upstream_slots
        .clone()
        .acquire_many_owned(4)
        .await
        .unwrap();
    let error = connection_status(State(state), Path("elasticsearch".to_owned()))
        .await
        .unwrap_err();
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "upstream_capacity_unavailable");
    assert!(!body.to_string().contains("private-status"));
}

#[tokio::test]
async fn loki_oauth_connection_create_edit_and_switch_keep_credentials_private() {
    let (_directory, storage) = status_storage().await;
    let state = state(storage.clone());
    let server = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"access_token":"access-token","token_type":"Bearer","expires_in":3600}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/loki/api/v1/labels"))
        .and(matchers::header("authorization", "Bearer access-token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"status":"success","data":[]})),
        )
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/loki/api/v1/labels"))
        .and(|request: &wiremock::Request| !request.headers.contains_key("authorization"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"status":"success","data":[]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let added = add_connection(
        State(state.clone()),
        Json(
            serde_json::from_value(json!({
                "name":"logs","connection_type":"loki","url":server.uri(),
                "oauth_token_url":format!("{}/token", server.uri()),
                "oauth_client_id":"private-client-id","oauth_client_secret":"private-client-secret"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let listed = connections(State(state.clone())).await.unwrap().0;
    assert!(!listed.to_string().contains("private-client-id"));
    assert!(!listed.to_string().contains("private-client-secret"));
    assert_eq!(
        listed["connections"][0]["configuration"]["auth_type"],
        "oauth2"
    );
    let edited = update_connection(
        State(state.clone()),
        Path("logs".to_owned()),
        headers(added.0["revision"].as_str().unwrap()),
        Json(
            serde_json::from_value(json!({"name":"logs","url":server.uri(),"auth_type":"oauth2"}))
                .unwrap(),
        ),
    )
    .await
    .unwrap();
    let saved = storage.connection("logs").await.unwrap().record;
    assert_eq!(saved.config["oauth_client_secret"], "private-client-secret");
    let _ = update_connection(
        State(state),
        Path("logs".to_owned()),
        headers(edited.0["revision"].as_str().unwrap()),
        Json(
            serde_json::from_value(json!({"name":"logs","url":server.uri(),"auth_type":"none"}))
                .unwrap(),
        ),
    )
    .await
    .unwrap();
    let saved = storage.connection("logs").await.unwrap().record;
    assert!(!saved.config.contains_key("oauth_client_id"));
    assert!(!saved.config.contains_key("oauth_client_secret"));
}

#[tokio::test]
async fn filesystem_api_retains_and_replaces_credentials_on_edit_and_reopen() {
    use crate::storage::PersistenceOptions;
    use base64::{engine::general_purpose::STANDARD, Engine};
    let directory = tempfile::tempdir().unwrap();
    let options = PersistenceOptions::Filesystem {
        path: directory.path().to_owned(),
        key: STANDARD.encode([7u8; 32]),
        key_id: "v1".to_owned(),
    };
    let storage = Storage::open(options.clone()).await.unwrap();
    let state = state(storage.clone());
    let server = MockServer::start().await;
    for (id, password, authorization) in [
        ("blank", "", "Basic ZXhwbG9yZXI6"),
        (
            "secret",
            "private-test-password",
            "Basic ZXhwbG9yZXI6cHJpdmF0ZS10ZXN0LXBhc3N3b3Jk",
        ),
    ] {
        Mock::given(matchers::method("POST"))
            .and(matchers::body_string("SELECT 1 FORMAT JSON"))
            .and(matchers::header("authorization", authorization))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"meta":[],"data":[{"1":1}],"rows":1})),
            )
            .expect(2)
            .mount(&server)
            .await;
        let added = add_connection(State(state.clone()), Json(serde_json::from_value(json!({"name":id,"connection_type":"clickhouse","url":server.uri(),"username":"explorer","password":password})).unwrap())).await.unwrap();
        let retained = update_connection(
            State(state.clone()),
            Path(id.to_owned()),
            headers(added.0["revision"].as_str().unwrap()),
            Json(
                serde_json::from_value(
                    json!({"name":id,"url":server.uri(),"connection_type":"elasticsearch"}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        let saved = storage.connection(id).await.unwrap();
        assert_eq!(saved.record.integration_id, "clickhouse");
        assert_eq!(saved.record.config["username"], "explorer");
        assert_eq!(saved.record.config["password"], password);
        let replacement = if id == "blank" { " replacement " } else { "" };
        Mock::given(matchers::method("POST"))
            .and(matchers::body_string("SELECT 1 FORMAT JSON"))
            .and(matchers::header(
                "authorization",
                format!(
                    "Basic {}",
                    STANDARD.encode(format!("replacement:{replacement}"))
                ),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"meta":[],"data":[],"rows":0})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let _ = update_connection(State(state.clone()), Path(id.to_owned()), headers(retained.0["revision"].as_str().unwrap()),
            Json(serde_json::from_value(json!({"name":id,"url":server.uri(),"username":"replacement","password":replacement,"database":null})).unwrap())).await.unwrap();
        let saved = storage.connection(id).await.unwrap();
        assert_eq!(saved.record.config["username"], "replacement");
        assert_eq!(saved.record.config["password"], replacement);
        assert_eq!(saved.record.config["database"], Value::Null);
        for malformed in [Value::Null, json!(false), json!(1), json!([]), json!({})] {
            for secret in ["username", "password"] {
                let mut request = json!({"name":id,"url":server.uri()})
                    .as_object()
                    .unwrap()
                    .clone();
                request.insert(secret.to_owned(), malformed.clone());
                let error = update_connection(
                    State(state.clone()),
                    Path(id.to_owned()),
                    headers(&saved.record.revision),
                    Json(serde_json::from_value(Value::Object(request)).unwrap()),
                )
                .await
                .unwrap_err();
                assert_eq!(error.into_response().status(), StatusCode::BAD_REQUEST);
                let unchanged = storage.connection(id).await.unwrap().record;
                assert_eq!(unchanged.config, saved.record.config);
                assert_eq!(unchanged.revision, saved.record.revision);
            }
        }
    }
    let listed = connections(State(state.clone())).await.unwrap().0;
    assert!(!listed.to_string().contains("private-test-password"));
    assert!(!listed.to_string().contains("explorer"));
    for connection in listed["connections"].as_array().unwrap() {
        assert!(connection["configuration"].get("username").is_none());
        assert!(connection["configuration"].get("password").is_none());
    }
    drop(state);
    drop(storage);
    let reopened = Storage::open(options).await.unwrap();
    assert_eq!(
        reopened.connection("blank").await.unwrap().record.config["password"],
        " replacement "
    );
    assert_eq!(
        reopened.connection("secret").await.unwrap().record.config["password"],
        ""
    );
}
#[test]
fn preconditions_are_single_quoted_opaque_tokens() {
    assert!(matches!(
        if_match(&HeaderMap::new()),
        Err(ApiError::PreconditionRequired)
    ));
    assert_eq!(
        ApiError::PreconditionRequired.into_response().status(),
        StatusCode::PRECONDITION_REQUIRED
    );
    assert_eq!(
        ApiError::Storage(StorageError::Conflict)
            .into_response()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(if_match(&headers("opaque-v1")).unwrap(), "opaque-v1");
    for value in ["*", "W/\"token\"", "token", "\"\"", "\"a\", \"b\""] {
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_MATCH, value.parse().unwrap());
        assert!(if_match(&headers).is_err());
    }
    let mut duplicate = headers("one");
    duplicate.append(header::IF_MATCH, "\"two\"".parse().unwrap());
    assert!(if_match(&duplicate).is_err());
}

#[tokio::test]
async fn filesystem_api_infers_legacy_auth_and_switches_credentials_safely() {
    use crate::storage::PersistenceOptions;
    use base64::{engine::general_purpose::STANDARD, Engine};
    let directory = tempfile::tempdir().unwrap();
    let options = PersistenceOptions::Filesystem {
        path: directory.path().to_owned(),
        key: STANDARD.encode([8u8; 32]),
        key_id: "v1".to_owned(),
    };
    let storage = Storage::open(options.clone()).await.unwrap();
    let state = state(storage.clone());
    let server = MockServer::start().await;
    for (id, credentials) in [
        (
            "basic",
            json!({"username":"reader","password":" original "}),
        ),
        ("none", json!({})),
        ("api_key", json!({"api_key":"legacy-key"})),
    ] {
        let mut config = credentials.as_object().unwrap().clone();
        config.insert("url".to_owned(), json!(server.uri()));
        storage
            .create_connection(StoredConnection {
                id: id.to_owned(),
                name: id.to_owned(),
                integration_id: "elasticsearch".to_owned(),
                config,
                revision: String::new(),
            })
            .await
            .unwrap();
    }
    let listed = connections(State(state.clone())).await.unwrap().0;
    for connection in listed["connections"].as_array().unwrap() {
        assert_eq!(connection["configuration"]["auth_type"], connection["id"]);
        for secret in ["username", "password", "api_key"] {
            assert!(connection["configuration"].get(secret).is_none());
        }
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    let basic_header = |credentials: &str| format!("Basic {}", STANDARD.encode(credentials));
    for (updates, authorization, mode) in [
        (
            json!({"auth_type":"basic"}),
            Some(basic_header("reader: original ")),
            "basic",
        ),
        (
            json!({"auth_type":"basic","username":"replacement"}),
            Some(basic_header("replacement: original ")),
            "basic",
        ),
        (
            json!({"auth_type":"basic","password":" rotated "}),
            Some(basic_header("replacement: rotated ")),
            "basic",
        ),
        (
            json!({"auth_type":"basic","password":"   "}),
            Some(basic_header("replacement:   ")),
            "basic",
        ),
        (
            json!({"auth_type":"api_key","api_key":"first-key"}),
            Some("ApiKey first-key".to_owned()),
            "api_key",
        ),
        (
            json!({"auth_type":"api_key"}),
            Some("ApiKey first-key".to_owned()),
            "api_key",
        ),
        (
            json!({"api_key":"second-key"}),
            Some("ApiKey second-key".to_owned()),
            "api_key",
        ),
        (json!({"auth_type":"none"}), None, "none"),
        (
            json!({"auth_type":"basic","username":"reader","password":"again"}),
            Some(basic_header("reader:again")),
            "basic",
        ),
        (json!({"auth_type":"none"}), None, "none"),
        (
            json!({"auth_type":"api_key","api_key":"third-key"}),
            Some("ApiKey third-key".to_owned()),
            "api_key",
        ),
        (
            json!({"auth_type":"basic","username":"reader","password":"final"}),
            Some(basic_header("reader:final")),
            "basic",
        ),
    ] {
        let mock = Mock::given(matchers::method("GET")).and(matchers::path("/_cat/indices"));
        let mock = if let Some(authorization) = authorization {
            mock.and(matchers::header("authorization", authorization))
        } else {
            mock.and(|request: &wiremock::Request| !request.headers.contains_key("authorization"))
        };
        mock.respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        let before = storage.connection("basic").await.unwrap().record;
        let mut request = updates.as_object().unwrap().clone();
        request.insert("name".to_owned(), json!("basic"));
        request.insert("url".to_owned(), json!(server.uri()));
        let _ = update_connection(
            State(state.clone()),
            Path("basic".to_owned()),
            headers(&before.revision),
            Json(serde_json::from_value(Value::Object(request)).unwrap()),
        )
        .await
        .unwrap();
        let saved = storage.connection("basic").await.unwrap().record;
        assert_ne!(saved.revision, before.revision);
        assert_eq!(saved.config["auth_type"], mode);
        for (secret, active) in [
            ("username", "basic"),
            ("password", "basic"),
            ("api_key", "api_key"),
        ] {
            assert_eq!(saved.config.contains_key(secret), mode == active);
        }
        if mode == "none" {
            for credentials in [
                json!({}),
                json!({"username":"reader"}),
                json!({"password":"secret"}),
            ] {
                let mut request = credentials.as_object().unwrap().clone();
                request.insert("name".to_owned(), json!("basic"));
                request.insert("url".to_owned(), json!(server.uri()));
                request.insert("auth_type".to_owned(), json!("basic"));
                let error = update_connection(
                    State(state.clone()),
                    Path("basic".to_owned()),
                    headers(&saved.revision),
                    Json(serde_json::from_value(Value::Object(request)).unwrap()),
                )
                .await
                .unwrap_err();
                assert_eq!(error.into_response().status(), StatusCode::BAD_REQUEST);
                let unchanged = storage.connection("basic").await.unwrap().record;
                assert_eq!(unchanged.config, saved.config);
                assert_eq!(unchanged.revision, saved.revision);
            }
        }
        server.verify().await;
        server.reset().await;
    }
    let original = storage.connection("basic").await.unwrap().record;
    for changes in [
        json!({"password":null}),
        json!({"username":false}),
        json!({"api_key":42}),
        json!({"password":[]}),
        json!({"password":{}}),
        json!({"auth_type":null}),
        json!({"auth_type":"unknown"}),
        json!({"auth_type":"basic","password":""}),
        json!({"auth_type":"api_key"}),
    ] {
        let mut request = changes.as_object().unwrap().clone();
        request.insert("name".to_owned(), json!("basic"));
        request.insert("url".to_owned(), json!(server.uri()));
        let error = update_connection(
            State(state.clone()),
            Path("basic".to_owned()),
            headers(&original.revision),
            Json(serde_json::from_value(Value::Object(request)).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.into_response().status(), StatusCode::BAD_REQUEST);
        let saved = storage.connection("basic").await.unwrap().record;
        assert_eq!(saved.config, original.config);
        assert_eq!(saved.revision, original.revision);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/_cat/indices"))
        .and(matchers::header("authorization", "ApiKey rejected-key"))
        .respond_with(ResponseTemplate::new(401).set_body_string("rejected-key"))
        .expect(1)
        .mount(&server)
        .await;
    let error = update_connection(State(state.clone()), Path("basic".to_owned()), headers(&original.revision),
        Json(serde_json::from_value(json!({"name":"basic","url":server.uri(),"auth_type":"api_key","api_key":"rejected-key"})).unwrap())).await.unwrap_err();
    assert_eq!(error.into_response().status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        storage.connection("basic").await.unwrap().record.config,
        original.config
    );
    server.verify().await;
    server.reset().await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/_cat/indices"))
        .and(matchers::header(
            "authorization",
            basic_header("reader:duplicate"),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    assert!(matches!(
        update_connection(
            State(state.clone()),
            Path("basic".to_owned()),
            headers(&original.revision),
            Json(
                serde_json::from_value(
                    json!({"name":"none","url":server.uri(),"password":"duplicate"})
                )
                .unwrap()
            )
        )
        .await,
        Err(ApiError::Storage(StorageError::Duplicate))
    ));
    assert_eq!(
        storage.connection("basic").await.unwrap().record.config,
        original.config
    );
    assert_eq!(
        storage.connection("basic").await.unwrap().record.revision,
        original.revision
    );
    server.verify().await;
    server.reset().await;
    for password in ["winner-one", "winner-two"] {
        Mock::given(matchers::method("GET"))
            .and(matchers::path("/_cat/indices"))
            .and(matchers::header(
                "authorization",
                basic_header(&format!("reader:{password}")),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([]))
                    .set_delay(std::time::Duration::from_millis(30)),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    let update = |password| {
        update_connection(State(state.clone()), Path("basic".to_owned()), headers(&original.revision),
        Json(serde_json::from_value(json!({"name":"basic","url":server.uri(),"auth_type":"basic","password":password})).unwrap()))
    };
    let (first, second) = tokio::join!(update("winner-one"), update("winner-two"));
    let (winner, loser, password) = if first.is_ok() {
        (first, second, "winner-one")
    } else {
        (second, first, "winner-two")
    };
    let winner = winner.unwrap();
    assert!(matches!(
        loser,
        Err(ApiError::Storage(StorageError::Conflict))
    ));
    let saved = storage.connection("basic").await.unwrap().record;
    assert_eq!(saved.config["password"], password);
    assert_eq!(saved.config["username"], "reader");
    assert_eq!(json!(saved.revision), winner.0["revision"]);
    server.verify().await;
    let listed = connections(State(state.clone())).await.unwrap().0;
    for connection in listed["connections"].as_array().unwrap() {
        for secret in ["username", "password", "api_key"] {
            assert!(connection["configuration"].get(secret).is_none());
        }
    }
    drop(state);
    drop(storage);
    let reopened = Storage::open(options).await.unwrap();
    let persisted = reopened.connection("basic").await.unwrap().record;
    assert_eq!(persisted.config, saved.config);
    assert_eq!(persisted.revision, saved.revision);
}
#[test]
fn names_endpoints_catalog_and_time_ranges_preserve_validation() {
    assert_eq!(connection_id("My Analytics").unwrap(), "my-analytics");
    assert!(connection_id("../secret").is_err());
    assert_eq!(
        safe_endpoint("https://user:secret@example.com/path?key=secret#secret"),
        "https://example.com/path"
    );
    assert_eq!(safe_endpoint("private-invalid-url"), "");
    let ids: Vec<_> = registered().into_iter().map(|entry| entry.id).collect();
    assert!(ids.contains(&"elasticsearch") && ids.contains(&"clickhouse"));
    assert!(serde_json::from_value::<AddConnectionRequest>(
        json!({"name":"CH","connection_type":"clickhouse","url":"http://localhost:8123"})
    )
    .is_ok());
    for (field, start, end) in [
        (Some("created_at"), 2000, 1000),
        (None, 1000, 2000),
        (Some(""), 1000, 2000),
        (Some("created_at"), i64::MIN, 0),
    ] {
        let request: SearchRequest = serde_json::from_value(json!({"index":"events","histogram_field":field,"time_range":{"start":start,"end":end}})).unwrap();
        assert!(matches!(
            validate_search(&request),
            Err(ApiError::InvalidTimeRange)
        ));
    }
}
struct CapabilityConnector;
impl Connector for CapabilityConnector {
    fn test_connection(&self) -> crate::data_connectors::ConnectorFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn indices(
        &self,
    ) -> crate::data_connectors::ConnectorFuture<'_, Vec<crate::data_connectors::IndexSummary>>
    {
        Box::pin(async {
            Ok(vec![crate::data_connectors::IndexSummary {
                name: "events".to_owned(),
                document_count: None,
                health: None,
            }])
        })
    }
    fn fields<'a>(
        &'a self,
        index: &'a str,
    ) -> crate::data_connectors::ConnectorFuture<'a, Vec<crate::data_connectors::FieldSummary>>
    {
        Box::pin(async move {
            if !matches!(index, "events" | "events-*") {
                return Ok(Vec::new());
            }
            Ok(vec![
                crate::data_connectors::FieldSummary {
                    name: "clock".to_owned(),
                    field_type: "source_specific_clock".to_owned(),
                    is_time_field: true,
                },
                crate::data_connectors::FieldSummary {
                    name: "not_clock".to_owned(),
                    field_type: "date".to_owned(),
                    is_time_field: false,
                },
            ])
        })
    }
    fn search(&self, request: SearchRequest) -> crate::data_connectors::ConnectorFuture<'_, Value> {
        Box::pin(async move { Ok(json!({"query":request.query,"from":request.from})) })
    }
    fn document<'a>(
        &'a self,
        index: &'a str,
        id: &'a str,
    ) -> crate::data_connectors::ConnectorFuture<'a, Value> {
        Box::pin(async move { Ok(json!({"index":index,"id":id,"found":true})) })
    }
}
#[tokio::test]
async fn source_validation_uses_capabilities_not_type_names() {
    assert_eq!(
        validate_source(&CapabilityConnector, "events", "clock")
            .await
            .unwrap(),
        "clock"
    );
    assert_eq!(
        validate_source(&CapabilityConnector, "events-*", "clock")
            .await
            .unwrap(),
        "clock"
    );
    assert!(validate_source(&CapabilityConnector, "events", "not_clock")
        .await
        .is_err());
    assert!(validate_source(&CapabilityConnector, "missing", "clock")
        .await
        .is_err());
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL and CONFIG_ENCRYPTION_KEY"]
async fn api_preserves_redaction_authentication_preconditions_and_capacity() {
    let database = TestDatabase::new().await;
    let state = state(database.storage.clone());
    let server = MockServer::start().await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/_cat/indices"))
        .and(matchers::header("authorization", "ApiKey private-api-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/_cat/indices"))
        .and(matchers::header(
            "authorization",
            "Basic cmVwbGFjZW1lbnQ6cmVwbGFjZW1lbnQ=",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    assert!(matches!(
        add_connection(
            State(state.clone()),
            Json(
                serde_json::from_value(
                    json!({"name":"Unknown","connection_type":"unknown","url":server.uri()})
                )
                .unwrap()
            )
        )
        .await,
        Err(ApiError::InvalidConnection)
    ));
    let added = add_connection(State(state.clone()), Json(serde_json::from_value(json!({"name":"ES","connection_type":"elasticsearch","url":server.uri(),
        "auth_type":"api_key","api_key":"private-api-key","tls_insecure":false,"unlisted_secret":"private-unlisted"})).unwrap())).await.unwrap();
    let original = added.0["revision"].as_str().unwrap();
    let edit = || {
        Json(serde_json::from_value(json!({"name":"ES Renamed","url":server.uri(),"api_key":"replacement","username":"replacement","password":"replacement",
        "auth_type":"basic","tls_insecure":true,"connection_type":"clickhouse","unlisted_secret":"replacement"})).unwrap())
    };
    assert!(matches!(
        update_connection(
            State(state.clone()),
            Path("es".to_owned()),
            HeaderMap::new(),
            edit()
        )
        .await,
        Err(ApiError::PreconditionRequired)
    ));
    let updated = update_connection(
        State(state.clone()),
        Path("es".to_owned()),
        headers(original),
        edit(),
    )
    .await
    .unwrap();
    let saved = get_connection(&state, "es-renamed").await.unwrap();
    assert!(!saved.record.config.contains_key("api_key"));
    assert_eq!(saved.record.config["auth_type"], "basic");
    assert_eq!(saved.record.config["username"], "replacement");
    assert_eq!(saved.record.config["password"], "replacement");
    assert_eq!(saved.record.config["tls_insecure"], false);
    assert_eq!(saved.record.config["unlisted_secret"], "private-unlisted");
    let listed = connections(State(state.clone())).await.unwrap().0;
    assert!(!listed.to_string().contains("private-api-key"));
    assert!(!listed.to_string().contains("private-unlisted"));
    assert!(listed["connections"][0]["configuration"]
        .get("username")
        .is_none());
    assert!(listed["connections"][0]["configuration"]
        .get("password")
        .is_none());
    assert_eq!(listed["connections"][0]["revision"], updated.0["revision"]);
    assert!(matches!(
        remove_connection(
            State(state.clone()),
            Path("es-renamed".to_owned()),
            headers(original)
        )
        .await,
        Err(ApiError::Storage(StorageError::Conflict))
    ));
    let single = AppState {
        storage: database.storage.clone(),
        upstream_slots: Arc::new(Semaphore::new(1)),
        ai_slots: Arc::new(Semaphore::new(1)),
        investigations: Arc::default(),
        ai_probe_timeout: Duration::from_secs(15),
    };
    let permit = acquire(&single).await.unwrap();
    assert!(matches!(
        connection_indices(State(single.clone()), Path("missing".to_owned())).await,
        Err(ApiError::Unavailable)
    ));
    drop(permit);
    remove_connection(
        State(state),
        Path("es-renamed".to_owned()),
        headers(updated.0["revision"].as_str().unwrap()),
    )
    .await
    .unwrap();
    database.finish().await;
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL and CONFIG_ENCRYPTION_KEY"]
async fn api_views_validate_before_writes_and_cascade_delete() {
    let database = TestDatabase::new().await;
    let state = state(database.storage.clone());
    let server = MockServer::start().await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/_cat/indices"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"index":"logs","docs.count":"10","health":"green"}])),
        )
        .mount(&server)
        .await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/logs/_field_caps"))
        .and(matchers::query_param("fields", "*"))
        .and(matchers::query_param("include_unmapped", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"fields":{
            "timestamp":{"date":{"type":"date","metadata_field":false,"searchable":true,"aggregatable":true}},
            "message":{"keyword":{"type":"keyword","metadata_field":false,"searchable":true,"aggregatable":true}}
        }})))
        .mount(&server)
        .await;
    let source_revision = database
        .storage
        .create_connection(StoredConnection {
            id: "source".to_owned(),
            name: "Source".to_owned(),
            integration_id: "elasticsearch".to_owned(),
            config: serde_json::from_value(json!({"url":server.uri()})).unwrap(),
            revision: String::new(),
        })
        .await
        .unwrap();
    for (source, index, field) in [
        ("missing", "logs", "timestamp"),
        ("source", "missing", "timestamp"),
        ("source", "logs", "message"),
    ] {
        assert!(create_data_view(
            State(state.clone()),
            Json(CreateDataViewRequest {
                name: "Logs view".to_owned(),
                connection_id: source.to_owned(),
                index: index.to_owned(),
                time_field: field.to_owned(),
                explore_mode: Some(crate::storage::ExploreMode::Logs),
            })
        )
        .await
        .is_err());
        assert!(database.storage.views().await.unwrap().is_empty());
    }
    let request = || {
        Json(CreateDataViewRequest {
            name: "Logs view".to_owned(),
            connection_id: "source".to_owned(),
            index: "logs".to_owned(),
            time_field: "timestamp".to_owned(),
            explore_mode: Some(crate::storage::ExploreMode::Logs),
        })
    };
    let created = create_data_view(State(state.clone()), request())
        .await
        .unwrap();
    let revision = created.0["revision"].as_str().unwrap();
    assert!(create_data_view(State(state.clone()), request())
        .await
        .is_err());
    let updated = update_data_view(
        State(state.clone()),
        Path("logs-view".to_owned()),
        headers(revision),
        request(),
    )
    .await
    .unwrap();
    assert!(matches!(
        remove_data_view(
            State(state.clone()),
            Path("logs-view".to_owned()),
            headers(revision)
        )
        .await,
        Err(ApiError::Storage(StorageError::Conflict))
    ));
    remove_data_view(
        State(state.clone()),
        Path("logs-view".to_owned()),
        headers(updated.0["revision"].as_str().unwrap()),
    )
    .await
    .unwrap();
    let _ = create_data_view(State(state.clone()), request())
        .await
        .unwrap();
    remove_connection(
        State(state),
        Path("source".to_owned()),
        headers(&source_revision),
    )
    .await
    .unwrap();
    assert!(database.storage.views().await.unwrap().is_empty());
    database.finish().await;
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL and CONFIG_ENCRYPTION_KEY"]
async fn clickhouse_edits_retain_credentials_and_allow_blank_passwords() {
    let database = TestDatabase::new().await;
    let state = state(database.storage.clone());
    let server = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::body_string("SELECT 1 FORMAT JSON"))
        .and(matchers::header("authorization", "Basic ZXhwbG9yZXI6"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"meta":[],"data":[{"1":1}],"rows":1})),
        )
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(matchers::method("POST"))
        .and(matchers::body_string("SELECT 1 FORMAT JSON"))
        .and(matchers::header(
            "authorization",
            "Basic b3RoZXI6Y2hhbmdlZA==",
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"meta":[],"data":[],"rows":0})),
        )
        .expect(1)
        .mount(&server)
        .await;
    for password in [Some(""), None] {
        let name = if password.is_some() {
            "Blank"
        } else {
            "Omitted"
        };
        let _ = add_connection(State(state.clone()),Json(serde_json::from_value(json!({"name":name,"connection_type":"clickhouse","url":server.uri(),"username":"explorer","password":password,"database":"analytics"})).unwrap())).await.unwrap();
    }
    for (changes, expected) in [
        (json!({}), json!("analytics")),
        (
            json!({"database":null,"username":"other","password":"changed"}),
            Value::Null,
        ),
    ] {
        let saved = get_connection(&state, "blank").await.unwrap();
        let mut request = changes.as_object().unwrap().clone();
        request.insert("name".to_owned(), json!("Blank"));
        request.insert("url".to_owned(), json!(server.uri()));
        let _ = update_connection(
            State(state.clone()),
            Path("blank".to_owned()),
            headers(&saved.record.revision),
            Json(serde_json::from_value(Value::Object(request)).unwrap()),
        )
        .await
        .unwrap();
        let saved = get_connection(&state, "blank").await.unwrap();
        assert_eq!(saved.record.config["database"], expected);
        assert_eq!(
            saved.record.config["username"],
            if expected.is_null() {
                "other"
            } else {
                "explorer"
            }
        );
        assert_eq!(
            saved.record.config["password"],
            if expected.is_null() { "changed" } else { "" }
        );
    }
    let listed = connections(State(state)).await.unwrap().0;
    assert!(listed["connections"][0]["configuration"]
        .get("password")
        .is_none());
    database.finish().await;
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL and CONFIG_ENCRYPTION_KEY"]
async fn http_routes_enforce_preconditions_cors_settings_and_health() {
    let database = TestDatabase::new().await;
    let app = router(
        "http://localhost:5173".parse().unwrap(),
        database.storage.clone(),
    );
    for path in ["/api/connections/missing", "/api/data-views/missing"] {
        let request = axum::http::Request::builder()
            .method("DELETE")
            .uri(path)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::PRECONDITION_REQUIRED
        );
    }
    let request = axum::http::Request::builder()
        .method("OPTIONS")
        .uri("/api/settings")
        .header("origin", "http://localhost:5173")
        .header("access-control-request-method", "PUT")
        .header("access-control-request-headers", "content-type,if-match")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert!(response.headers()["access-control-allow-headers"]
        .to_str()
        .unwrap()
        .contains("if-match"));
    let settings = database.storage.settings().await.unwrap();
    let request = axum::http::Request::builder()
        .method("PUT")
        .uri("/api/settings")
        .header("content-type", "application/json")
        .header("if-match", format!("\"{}\"", settings.revision))
        .body(axum::body::Body::from(
            r#"{"settings":{"theme":"dark","default_timezone":"UTC"}}"#,
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::OK
    );
    let request = axum::http::Request::builder()
        .method("PUT")
        .uri("/api/settings")
        .header("content-type", "application/json")
        .header("if-match", format!("\"{}\"", settings.revision))
        .body(axum::body::Body::from(r#"{"settings":{"theme":"light"}}"#))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let request = axum::http::Request::builder()
        .uri("/api/health/ready")
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::OK
    );
    database.storage.close().await;
    for path in ["/api/health", "/api/health/live", "/api/health/ready"] {
        let request = axum::http::Request::builder()
            .uri(path)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            if path.ends_with("ready") {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            }
        );
    }
    database.finish().await;
}
