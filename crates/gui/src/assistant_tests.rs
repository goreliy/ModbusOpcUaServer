use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};

fn model_server() -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let task = thread::spawn(move || {
        for step in 0..3 {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "model request missing at step {step}"
                        );
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert!(!request["tools"].as_array().unwrap().is_empty());
            let message = match step {
                0 => {
                    json!({"role":"assistant","content":"","tool_calls":[{"function":{"name":"get_config","arguments":{}}}]})
                }
                1 => {
                    let result: Value = serde_json::from_str(
                        request["messages"].as_array().unwrap().last().unwrap()["content"]
                            .as_str()
                            .unwrap(),
                    )
                    .unwrap();
                    assert!(result["revision"].is_string());
                    json!({"role":"assistant","content":"","tool_calls":[{"function":{"name":"patch_config","arguments":{"expected_revision":result["revision"],"patch":{"gateway":{"instance_name":"AI test"}},"apply":false}}}]})
                }
                _ => {
                    let messages = request["messages"].as_array().unwrap();
                    assert_eq!(messages.last().unwrap()["tool_name"], "patch_config");
                    json!({"role":"assistant","content":"Finished"})
                }
            };
            let response =
                json!({"message":message,"done":true,"eval_count":10,"eval_duration":1000000000})
                    .to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
        }
    });
    (address, task)
}
fn approval_scenario(approve: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let config = json!({"schema_version":"1","gateway":{"instance_name":"Before","data_dir":dir.path().join("data")},"mcp":{"port":0},"opcua":{"enabled":false},"poll_groups":[],"channels":[]});
    std::fs::write(&path, config.to_string()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let owner = runtime
        .block_on(svc_host::mcp::Controller::new(&path))
        .unwrap();
    let (endpoint, fake) = model_server();
    let (tx, rx) = mpsc::channel();
    let target = path.clone();
    let worker = thread::spawn(move || {
        chat(
            endpoint,
            "test:local".into(),
            vec![
                json!({"role":"system","content":SYSTEM}),
                json!({"role":"user","content":"Rename instance"}),
            ],
            target,
            tx,
            Arc::new(AtomicBool::new(false)),
        )
    });
    let mut asked = false;
    loop {
        match rx
            .recv_timeout(Duration::from_secs(20))
            .expect("chat event")
        {
            Event::Approval(name, args, answer) => {
                assert_eq!(name, "patch_config");
                assert_eq!(args["patch"]["gateway"]["instance_name"], "AI test");
                let before: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!(
                    before["gateway"]["instance_name"], "Before",
                    "mutation happened before approval"
                );
                asked = true;
                answer.send(approve).unwrap();
            }
            Event::Done(_, stats) => {
                assert!(stats.contains("30"));
                break;
            }
            Event::Error(e) => panic!("{e}"),
            _ => {}
        }
    }
    worker.join().unwrap().unwrap();
    fake.join().unwrap();
    let after: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        after["gateway"]["instance_name"],
        if approve { "AI test" } else { "Before" }
    );
    assert!(asked);
    assert!(!owner.view().running);
    runtime.block_on(owner.shutdown());
}
#[test]
fn local_model_edits_only_after_approval() {
    approval_scenario(true);
}
#[test]
fn declined_edit_never_reaches_mcp_mutation() {
    approval_scenario(false);
}
#[test]
fn changing_config_cancels_pending_actions_and_history() {
    let mut assistant = Assistant::default();
    let flag = assistant.cancel.clone();
    let (tx, rx) = mpsc::channel();
    assistant.approval = Some(("patch_config".into(), json!({}), tx));
    assistant
        .messages
        .push(json!({"role":"user","content":"old config"}));
    assistant.bind(Some(PathBuf::from("another-config.json")));
    assert!(flag.load(Ordering::Relaxed));
    assert!(assistant.approval.is_none());
    assert!(rx.recv().is_err());
    assert_eq!(assistant.messages.len(), 1);
}

#[test]
#[ignore = "requires a running local Ollama with qwen3:8b"]
fn live_model_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let config = json!({"schema_version":"1","gateway":{"instance_name":"AI diagnostic test","data_dir":dir.path().join("data")},"mcp":{"port":0},"opcua":{"enabled":false},"poll_groups":[],"channels":[]});
    std::fs::write(&path, config.to_string()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let owner = runtime
        .block_on(svc_host::mcp::Controller::new(&path))
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let target = path.clone();
    let worker = thread::spawn(move || {
        chat_with_mode(
            "http://127.0.0.1:11434".into(),
            "qwen3:8b".into(),
            vec![
                json!({"role":"system","content":""}),
                json!({"role":"user","content":"Show the configured channels and errors. Use tools to check facts."}),
            ],
            target,
            tx,
            Arc::new(AtomicBool::new(false)),
            false,
        )
    });
    let mut tool_called = false;
    let started = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_secs(1210)).unwrap() {
            Event::Text(text) => {
                if text.starts_with("MCP") {
                    tool_called = true;
                }
                println!("{}", text);
            }
            Event::Approval(..) => panic!("diagnostics requested mutation"),
            Event::Done(_, stats) => {
                println!("{stats}");
                break;
            }
            Event::Error(error) => panic!("{error}"),
            _ => {}
        }
    }
    worker.join().unwrap().unwrap();
    assert!(tool_called, "model did not use diagnostics");
    let after: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(after, config);
    assert!(!owner.view().running);
    runtime.block_on(owner.shutdown());
    println!(
        "Live model + MCP verified in {:.1}s",
        started.elapsed().as_secs_f64()
    );
}

#[test]
fn cancelling_waiting_model_request_returns_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let config = json!({"schema_version":"1","gateway":{"data_dir":dir.path().join("data")},"mcp":{"port":0},"opcua":{"enabled":false},"poll_groups":[],"channels":[]});
    std::fs::write(&path, config.to_string()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let owner = runtime
        .block_on(svc_host::mcp::Controller::new(&path))
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut buffer = [0; 8192];
        socket.read(&mut buffer).unwrap();
        accepted_tx.send(()).unwrap();
        loop {
            match socket.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                _ => {}
            }
        }
    });
    let flag = Arc::new(AtomicBool::new(false));
    let cancel = flag.clone();
    let (tx, _rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        result_tx
            .send(chat_with_mode(
                endpoint,
                "test".into(),
                vec![json!({"role":"system","content":""})],
                path,
                tx,
                cancel,
                false,
            ))
            .unwrap();
    });
    accepted_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let started = Instant::now();
    flag.store(true, Ordering::Relaxed);
    assert!(result_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    worker.join().unwrap();
    server.join().unwrap();
    runtime.block_on(owner.shutdown());
}

fn chat_frame(
    app: &mut Assistant,
    ctx: &egui::Context,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| app.ui(ui, None, false));
    })
}
#[test]
fn chat_keeps_composer_in_view_and_scrolls_long_replies() {
    for size in [egui::vec2(680.0, 480.0), egui::vec2(1200.0, 800.0)] {
        let ctx = egui::Context::default();
        let mut app = Assistant::default();
        app.transcript.push(("User".into(), "Show channels".into()));
        app.transcript
            .push(("Assistant".into(), "Visible answer line\n".repeat(400)));
        for _ in 0..3 {
            let _ = chat_frame(&mut app, &ctx, size, vec![]);
        }
        let (composer, chat, content) = app.last_layout.unwrap();
        assert!(
            composer.bottom() <= size.y + 0.1,
            "composer escaped {composer:?}"
        );
        assert!(
            chat.bottom() <= composer.top() + 0.1,
            "chat overlaps input: {chat:?} {composer:?}"
        );
        assert!(chat.height() > 100.0, "chat collapsed {chat:?}");
        assert!(content.y > chat.height(), "long answer did not overflow");
        let before = app.last_scroll_offset;
        assert!(
            before > 0.0,
            "chat should initially follow the latest message"
        );
        let point = chat.center();
        let _ = chat_frame(
            &mut app,
            &ctx,
            size,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 300.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let (after_composer, after_chat, _) = app.last_layout.unwrap();
        assert_eq!(composer, after_composer);
        assert_eq!(chat, after_chat);
        for _ in 0..6 {
            let _ = chat_frame(&mut app, &ctx, size, vec![]);
        }
        assert!(
            app.last_scroll_offset < before,
            "mouse wheel did not scroll conversation upwards"
        );
    }
}
#[test]
fn raw_tool_payloads_are_absent_from_the_chat_paint() {
    let ctx = egui::Context::default();
    let mut app = Assistant::default();
    let marker = "PRIVATE_RAW_TOOL_MARKER";
    app.transcript.push((
        "Assistant".into(),
        format!(
            "MCP \u{00b7} list_devices\n{{\"raw\":\"{}\"}}",
            marker.repeat(2000)
        ),
    ));
    app.transcript
        .push(("Assistant".into(), "Human readable answer".into()));
    let output = chat_frame(&mut app, &ctx, egui::vec2(900.0, 600.0), vec![]);
    fn painted_text(shape: &egui::epaint::Shape, text: &mut String) {
        match shape {
            egui::epaint::Shape::Text(t) => text.push_str(t.galley.text()),
            egui::epaint::Shape::Vec(shapes) => {
                for s in shapes {
                    painted_text(s, text);
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        painted_text(&clipped.shape, &mut text);
    }
    assert!(!text.contains(marker));
    assert!(text.contains("Human readable answer"));
    let (_, chat, content) = app.last_layout.unwrap();
    assert!(
        content.y <= chat.height(),
        "raw JSON inflated chat scroll range"
    );
    assert!(!app.settings_open && !app.diagnostics_open);
}
