//! A server and a desktop in one process, joined by a real socket, with a scripted agent.

use std::os::unix::fs::PermissionsExt;

use workmate_core::session::RemoteAsk;

use super::*;

/// An agent that answers every prompt, and says how many prompts it has had: so a test can see
/// that the same agent, with its memory, answered each time.
fn counting_agent(dir: &std::path::Path) -> String {
    let session_file = dir.join("counting-pi-session.jsonl");
    std::fs::write(&session_file, "").unwrap();
    let script = dir.join("counting-pi.sh");
    let body = r#"#!/bin/sh
n=0
while IFS= read -r line; do
  case "$line" in
    *'"get_state"'*) printf '{"id":"wm-1","type":"response","command":"get_state","success":true,"data":{"sessionFile":"SESSION","sessionId":"fake-id"}}\n' ;;
    *'"prompt"'*) n=$((n+1)); printf '{"type":"agent_start"}\n'; printf '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Answer %s from the server."}],"stopReason":"stop"}}\n' "$n"; printf '{"type":"agent_settled","aborted":false}\n' ;;
  esac
done
"#
    .replace("SESSION", &session_file.display().to_string());
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script.display().to_string()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn replies(hub: &Arc<Hub>) -> Vec<String> {
    hub.session().transcript.iter().filter(|l| l.role == Role::Pet).map(|l| l.text.clone()).collect()
}

#[test]
fn a_conversation_on_the_server_is_continued_from_a_desktop() {
    let tmp = std::env::temp_dir().join(format!("workmate-link-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let _home = lock(&HOME);
    unsafe {
        std::env::set_var("WORKMATE_HOME", &tmp);
    }
    // The server: its own journal, an agent, no screen.
    let settings = Settings { provider: "fake".into(), model: "fake-model".into(), pi_path: counting_agent(&tmp), ..Settings::default() };
    let server = build(Journal::in_memory().unwrap(), settings, false, true);
    server.start_agent();
    server.start_clock();
    crate::remote::serve(&server, None).unwrap();
    // A desktop: its own journal, no agent of its own, linked to the server's socket.
    let settings = Settings { sync_server: format!("unix://{}", crate::remote::socket_path().display()), ..Settings::default() };
    let desktop = build(Journal::in_memory().unwrap(), settings, false, false);
    desktop.start_clock();
    crate::remote::stay_connected(&desktop);
    until("the desktop to reach the server", || desktop.server().is_some());
    let (server_id, desktop_id) = (server.session().device.clone(), desktop.session().device.clone());
    assert_eq!(desktop.server().unwrap().0, server_id);

    // A note written on the desktop is in the server's journal a moment later.
    desktop.submit("note the invoice is due Friday");
    until("the note to reach the server", || server.session().journal.search("invoice", 5).unwrap().len() == 1);

    // The desktop starts a conversation that lives on the server and types into it.
    desktop.new_session_on_server();
    let conversation = desktop.session().session_id.clone();
    assert_eq!(desktop.session().remote_home().as_deref(), Some(server_id.as_str()));
    desktop.submit("tidy the repo");
    until("the server's answer to show on the desktop", || replies(&desktop) == ["Answer 1 from the server."]);
    {
        let there = server.session();
        assert_eq!(there.session_id, conversation, "the server's agent is in that conversation");
        assert_eq!(there.remote_home(), None, "which is at home there");
    }
    {
        let here = desktop.session();
        assert_eq!(here.transcript.iter().filter(|l| l.role == Role::User).map(|l| l.text.as_str()).collect::<Vec<_>>(), ["tidy the repo"]);
        assert!(here.remote_sent.is_empty(), "nothing is left waiting to be sent");
        assert!(here.pi_session.is_none(), "the desktop started no agent of its own for it");
    }

    // It carries on, from the desktop, with the same agent: the answer counts up.
    desktop.submit("and the tests?");
    until("the second answer", || replies(&desktop).len() == 2);
    assert_eq!(replies(&desktop)[1], "Answer 2 from the server.");
    assert_eq!(replies(&server), replies(&desktop));

    // A message that arrives twice, as after a dropped connection, is asked once.
    let again = || RemoteAsk::Say { id: "again".into(), text: "one more".into(), fresh: false };
    server.asked(&desktop_id, &conversation, again());
    server.asked(&desktop_id, &conversation, again());
    until("the third answer", || replies(&desktop).len() == 3);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(replies(&server).len(), 3);

    // The server's agent wants approval: the desktop sees it, and answers it.
    let generation = server.generation.load(Ordering::SeqCst);
    server.on_agent(generation, PiEvent::Gate { request_id: "g1".into(), tool: "bash".into(), input: serde_json::json!({"command": "rm -r build"}) });
    assert_eq!(server.session().gates.len(), 1);
    until("the approval to show on the desktop", || desktop.session().gates.front().is_some_and(|g| g.summary.contains("rm -r build")));
    desktop.resolve_gate_for(None, true, false);
    until("the server to take the answer", || server.session().gates.is_empty());

    // The conversation is in the desktop's list, named as living on the server, and opening
    // it again from there shows it whole.
    desktop.new_session();
    let listed = {
        let session = desktop.session();
        desktop.history(&session)
    };
    assert!(listed.iter().any(|s| s.id == conversation && s.home.as_deref() == Some(server_id.as_str())));
    desktop.open_session(&conversation);
    assert_eq!(replies(&desktop).len(), 3);
    assert!(desktop.session().remote_home().is_some());

    // A second desktop has no SSH access. It comes in over WebSocket with an invitation, gets
    // everything the others wrote, and is let back in afterwards by the token it was given.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    crate::remote::serve(&server, Some(&format!("127.0.0.1:{port}"))).unwrap();
    let journal = Journal::in_memory().unwrap();
    workmate_core::mirror::set_note(&journal, "invite", &workmate_core::link::invite(&server.session().journal, now_ms()).unwrap()).unwrap();
    let settings = Settings { sync_server: format!("ws://127.0.0.1:{port}"), ..Settings::default() };
    let phone = build(journal, settings, false, false);
    phone.start_clock();
    crate::remote::stay_connected(&phone);
    until("the invited device to be let in", || phone.server().is_some());
    until("it to have the journal", || phone.session().journal.search("invoice", 5).unwrap().len() == 1);
    phone.open_session(&conversation);
    assert_eq!(replies(&phone).len(), 3, "and the conversation on the server");
    phone.submit("from the invited device");
    until("the server to answer it too", || replies(&phone).len() == 4);
    assert_eq!(replies(&desktop).len(), 4, "the first desktop, with the same conversation open, sees it as well");
    {
        let session = phone.session();
        let kept = workmate_core::mirror::note(&session.journal, "token").filter(|t| !t.is_empty()).or_else(|| stored_named_key("workmate-server"));
        assert!(kept.is_some(), "the token is kept for next time");
        assert_eq!(workmate_core::mirror::note(&session.journal, "invite").as_deref(), Some(""), "and the spent invitation is not");
    }
    // A device nobody invited is told so.
    let settings = Settings { sync_server: format!("ws://127.0.0.1:{port}"), ..Settings::default() };
    let journal = Journal::in_memory().unwrap();
    workmate_core::mirror::set_note(&journal, "invite", "not-a-real-code").unwrap();
    let stranger = build(journal, settings, false, false);
    crate::remote::stay_connected(&stranger);
    until("the stranger to be refused", || stranger.link_state().starts_with("The server refused this device"));
    assert!(stranger.session().journal.search("invoice", 5).unwrap().is_empty(), "and is sent nothing");
    let _ = std::fs::remove_dir_all(&tmp);
}
