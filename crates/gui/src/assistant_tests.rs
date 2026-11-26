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
