//! How update requests are paced, against the fake console pacing itself as
//! QEMU's VNC server does, over a link with latency.
//!
//! Time is tokio's paused clock: the numbers are what the protocol gives,
//! with nothing of this machine's speed in them.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use xen_vnc::protocol::{ClientMessage, client_msg};
use xen_vnc::testing::{MockConsole, delayed};
use xen_vnc::{Input, Options, Pacing, Rect, Screen, ServerEvent, client};

struct Session {
    screen: Arc<Screen>,
    inputs: mpsc::UnboundedSender<Input>,
    task: JoinHandle<xen_vnc::Result<()>>,
}

/// A session with `pacing` over a link with `delay` each way.
fn start(console: &MockConsole, delay: Duration, pacing: Pacing) -> Session {
    let (near, far) = delayed(delay);
    {
        let console = console.clone();
        tokio::spawn(async move {
            let _ = console.serve(far).await;
        });
    }
    let screen = Screen::new();
    let (inputs, mut rx) = mpsc::unbounded_channel();
    let task = {
        let screen = screen.clone();
        tokio::spawn(async move {
            let on_event = |_: ServerEvent| {};
            client::run_with(near, &screen, &mut rx, &on_event, Options { pacing }).await
        })
    };
    Session {
        screen,
        inputs,
        task,
    }
}

/// A guest whose screen changes every 5 ms, for `seconds`; returns the
/// updates per second the client received meanwhile.
async fn updates_per_second(delay: Duration, pacing: Pacing, seconds: u64) -> f64 {
    let console = MockConsole::new(320, 200);
    console.set_qemu_pacing(true);
    let s = start(&console, delay, pacing);
    // Let the session settle (handshake, first full update).
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = s.screen.stats().snapshot().updates;
    for i in 0..seconds * 200 {
        let shade = (i % 250) as u8;
        console.fill(Rect::new(20, 20, 64, 64), [shade, 255 - shade, 7]);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let after = s.screen.stats().snapshot().updates;
    s.task.abort();
    (after - before) as f64 / seconds as f64
}

#[tokio::test(start_paused = true)]
async fn a_changing_screen_arrives_at_the_servers_rate_whatever_the_latency() {
    // The server's tick allows 33 updates per second.
    for millis in [0u64, 15, 22, 50] {
        let delay = Duration::from_millis(millis);
        let paced = updates_per_second(delay, Pacing::Paced, 10).await;
        assert!(
            paced >= 25.0,
            "{millis} ms each way: {paced} updates per second"
        );
        assert!(paced <= 34.0, "{millis} ms each way: {paced}");
    }
}

/// What the request-after-decode of the original (and of this client before)
/// gives under the same test, and what a request on the header alone gives:
/// the reason for the periodic requests.
#[tokio::test(start_paused = true)]
async fn one_request_per_update_falls_behind_as_latency_grows() {
    let mut table = Vec::new();
    for millis in [0u64, 15, 22, 50] {
        let delay = Duration::from_millis(millis);
        let after = updates_per_second(delay, Pacing::AfterDecode, 10).await;
        let header = updates_per_second(delay, Pacing::OnHeader, 10).await;
        let paced = updates_per_second(delay, Pacing::Paced, 10).await;
        table.push((millis, after, header, paced));
    }
    println!("ms each way | after decode | on header | paced  (updates per second)");
    for (millis, after, header, paced) in &table {
        println!("{millis:>11} | {after:>12.1} | {header:>9.1} | {paced:>5.1}");
    }
    for (millis, after, _, paced) in &table {
        if *millis >= 15 {
            // Measured: 12.8 updates per second at 15 ms each way, 10.5 at
            // 22 ms and 6.5 at 50 ms, against 31.6 to 32.7 paced.
            assert!(
                *after < 20.0 && *paced > *after * 1.5,
                "{millis} ms each way: {after} against {paced}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_console_sends_no_request_beyond_the_pending_one() {
    let console = MockConsole::new(64, 64);
    console.set_qemu_pacing(true);
    let s = start(&console, Duration::from_millis(15), Pacing::Paced);
    // Past the first update and the active window after it.
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (full, incremental) = console.update_requests();
    assert_eq!(full, 1);
    assert!(incremental >= 1);
    let updates = console.updates_sent();
    // A quiet minute: nothing more is asked or sent.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(console.update_requests(), (full, incremental));
    assert_eq!(console.updates_sent(), updates);
    // The guest draws: the pending request is answered, and one more is
    // pending afterwards.
    console.fill(Rect::new(0, 0, 4, 4), [1, 2, 3]);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(console.updates_sent(), updates + 1);
    assert_eq!(
        s.screen.lock().framebuffer.pixel(1, 1),
        Some([1, 2, 3, 255])
    );
    let (_, later) = console.update_requests();
    assert!(later > incremental);
    let settled = console.update_requests();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(console.update_requests(), settled);
    s.task.abort();
}

#[tokio::test(start_paused = true)]
async fn input_makes_the_console_active_for_a_while() {
    let console = MockConsole::new(64, 64);
    console.set_qemu_pacing(true);
    let s = start(&console, Duration::from_millis(15), Pacing::Paced);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (_, before) = console.update_requests();
    s.inputs
        .send(Input::Pointer {
            buttons: 0,
            x: 5,
            y: 5,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (_, after) = console.update_requests();
    // About two seconds of requests 20 ms apart, then quiet again.
    let sent = after - before;
    assert!((80..=110).contains(&sent), "{sent} requests");
    s.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_text_console_and_a_hidden_one_get_no_periodic_requests() {
    // No QEMU Extended Key acknowledgement: `vncterm` (dom0, PV guests).
    let console = MockConsole::new(64, 64);
    console.set_ext_key(false);
    let s = start(&console, Duration::from_millis(15), Pacing::Paced);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(console.update_requests(), (1, 1));
    for i in 0..10u8 {
        console.fill(Rect::new(0, 0, 4, 4), [i, i, i]);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // One request per update, sent on its header.
    assert_eq!(console.update_requests(), (1, 11));
    s.task.abort();

    // A console whose view stopped drawing it.
    let console = MockConsole::new(64, 64);
    console.set_qemu_pacing(true);
    let s = start(&console, Duration::from_millis(15), Pacing::Paced);
    s.screen.mark_drawn();
    // Real time, for the view's clock: the drawing becomes old.
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!s.screen.is_shown());
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (_, before) = console.update_requests();
    let updates = console.updates_sent();
    for i in 0..10u8 {
        console.fill(Rect::new(0, 0, 4, 4), [i, 9, i]);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let (_, after) = console.update_requests();
    assert_eq!(after - before, (console.updates_sent() - updates) as usize);
    s.task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_resize_is_followed_by_a_full_request_of_the_new_size() {
    let console = MockConsole::new(64, 64);
    console.set_qemu_pacing(true);
    let s = start(&console, Duration::from_millis(15), Pacing::Paced);
    tokio::time::sleep(Duration::from_secs(5)).await;
    console.clear_received();
    console.resize(200, 100);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(s.screen.lock().framebuffer.width(), 200);
    assert_eq!(
        s.screen.lock().framebuffer.pixel(100, 50),
        Some([0, 64, 0, 255])
    );
    let received = console.received();
    assert!(received.iter().any(|m| matches!(
        m,
        ClientMessage::UpdateRequest {
            incremental: false,
            rect: Rect {
                width: 200,
                height: 100,
                ..
            }
        }
    )));
    // The requests after the resize ask for the new size.
    let last = received
        .iter()
        .rev()
        .find(|m| matches!(m, ClientMessage::UpdateRequest { .. }));
    assert!(matches!(
        last,
        Some(ClientMessage::UpdateRequest {
            rect: Rect {
                width: 200,
                height: 100,
                ..
            },
            ..
        })
    ));
    s.task.abort();
}

/// QEMU 4.2.1 drops a client that sends a message type it does not know
/// (and has neither ContinuousUpdates nor Fence): every message this client
/// can send is one of these.
#[test]
fn only_message_types_qemu_knows_are_ever_sent() {
    let every = [
        ClientMessage::SetPixelFormat(xen_vnc::protocol::PixelFormat::BGRX),
        ClientMessage::SetEncodings(xen_vnc::protocol::ENCODINGS.to_vec()),
        ClientMessage::UpdateRequest {
            incremental: true,
            rect: Rect::new(0, 0, 1, 1),
        },
        ClientMessage::Key {
            down: true,
            keysym: 0x61,
        },
        ClientMessage::QemuKey {
            down: true,
            keysym: 0x61,
            scancode: 0x1e,
        },
        ClientMessage::Pointer {
            buttons: 0,
            x: 0,
            y: 0,
        },
        ClientMessage::CutText(b"text".to_vec()),
    ];
    // Adding a variant must come here: this match has no wildcard.
    for message in &every {
        match message {
            ClientMessage::SetPixelFormat(_)
            | ClientMessage::SetEncodings(_)
            | ClientMessage::UpdateRequest { .. }
            | ClientMessage::Key { .. }
            | ClientMessage::QemuKey { .. }
            | ClientMessage::Pointer { .. }
            | ClientMessage::CutText(_) => {}
        }
    }
    let known = [
        client_msg::SET_PIXEL_FORMAT,
        client_msg::SET_ENCODINGS,
        client_msg::FRAMEBUFFER_UPDATE_REQUEST,
        client_msg::KEY_EVENT,
        client_msg::POINTER_EVENT,
        client_msg::CLIENT_CUT_TEXT,
        client_msg::QEMU,
    ];
    let mut types = Vec::new();
    for message in &every {
        let mut out = Vec::new();
        message.encode(&mut out);
        assert!(known.contains(&out[0]), "{message:?}");
        if out[0] == client_msg::QEMU {
            assert_eq!(out[1], client_msg::QEMU_EXT_KEY_EVENT);
        }
        types.push(out[0]);
    }
    types.sort_unstable();
    types.dedup();
    assert_eq!(types, [0, 2, 3, 4, 5, 6, 255]);
    // And the encodings asked for hold no ContinuousUpdates (-313) or
    // Fence (-312) pseudo-encoding.
    assert!(!xen_vnc::protocol::ENCODINGS.contains(&-313));
    assert!(!xen_vnc::protocol::ENCODINGS.contains(&-312));
}
