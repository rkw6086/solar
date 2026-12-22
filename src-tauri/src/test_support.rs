use crate::{engine::Engine, model::Orbit};

pub(crate) fn add_assistant(engine: &Engine) {
    engine
        .save_orbit(Orbit {
            id: "assistant".into(),
            name: "Sol".into(),
            role: "Personal assistant".into(),
            tasks: String::new(),
            personality: "Thoughtful and precise".into(),
            instructions: String::new(),
            color: "#f5b45b".into(),
            avatar_seed: None,
            model: String::new(),
            provider_id: String::new(),
            autonomy: "workspace".into(),
            tool_grants: ["files", "web", "memory", "collaboration"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            project_ids: vec![],
            x: None,
            y: None,
            enabled: true,
        })
        .unwrap();
}

#[cfg(any(feature = "desktop", target_os = "macos", target_os = "linux"))]
pub(crate) async fn read_model_request(stream: &mut tokio::net::TcpStream) -> serde_json::Value {
    use tokio::io::AsyncReadExt;

    let mut data = Vec::new();
    let mut buffer = [0; 4096];
    let (body_start, body_len) = loop {
        assert!(data.len() < 1024 * 1024);
        if let Some(end) = data.windows(4).position(|slice| slice == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&data[..end]).unwrap();
            assert!(headers.starts_with("POST /v1/chat/completions "));
            let body_len = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            assert!(body_len < 1024 * 1024);
            break (end + 4, body_len);
        }
        let count = stream.read(&mut buffer).await.unwrap();
        assert_ne!(count, 0);
        data.extend_from_slice(&buffer[..count]);
    };
    while data.len() < body_start + body_len {
        let count = stream.read(&mut buffer).await.unwrap();
        assert_ne!(count, 0);
        data.extend_from_slice(&buffer[..count]);
    }
    serde_json::from_slice(&data[body_start..body_start + body_len]).unwrap()
}

#[cfg(any(feature = "desktop", target_os = "macos", target_os = "linux"))]
pub(crate) async fn send_model_response(
    socket: &mut tokio::net::TcpStream,
    model: &str,
    delta: serde_json::Value,
    finish_reason: &str,
) {
    use serde_json::{Value, json};
    use tokio::io::AsyncWriteExt;
    let part = |delta: Value, finish: Option<&str>| {
        json!({
            "id": "completion-fixture", "model": model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        })
    };
    let body = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        part(delta, None),
        part(json!({}), Some(finish_reason))
    );
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len(),
    );
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}
