//! Manual smoke client for the GPUI candidate window.
//!
//! Usage:
//!   cargo run -p rime-shift-ime-ui --example demo_client -- <pipe-name>
//!
//! Start `rime-shift-ime-ui --pipe <pipe-name>` first. The client shows a
//! candidate list, waits so the window can be inspected, then updates and
//! hides it.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::thread;
use std::time::Duration;

use ui_protocol::{
    read_frame, write_frame, CandidateSnapshot, ConfirmOverlay, UiCommand, UiEvent, UiMode, UiTheme, PROTOCOL_VERSION,
};

fn main() {
    let pipe_name = std::env::args().nth(1).expect("usage: demo_client <pipe-name>");
    let mut pipe = connect(&pipe_name);
    write_frame(
        &mut pipe,
        &UiCommand::Hello {
            version: PROTOCOL_VERSION,
            client_id: 1,
        },
    )
    .expect("hello");
    let ready: Option<UiEvent> = read_frame(&mut pipe).expect("ready");
    println!("ready: {ready:?}");

    let mut reader = pipe.try_clone().expect("clone pipe");
    std::thread::spawn(move || {
        while let Ok(Some(event)) = read_frame::<_, UiEvent>(&mut reader) {
            println!("event: {event:?}");
        }
    });

    write_frame(&mut pipe, &UiCommand::Show(snapshot(0, "ni'hao", 0, false))).expect("show");
    thread::sleep(Duration::from_secs(4));
    write_frame(&mut pipe, &UiCommand::Update(snapshot(1, "ni'hao", 2, true))).expect("update");
    thread::sleep(Duration::from_secs(4));
    write_frame(&mut pipe, &UiCommand::Hide).expect("hide");
    thread::sleep(Duration::from_millis(500));
    write_frame(&mut pipe, &UiCommand::Shutdown).expect("shutdown");
}

fn connect(name: &str) -> std::fs::File {
    for _ in 0..40 {
        match OpenOptions::new().read(true).write(true).open(name) {
            Ok(file) => return file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(error) => panic!("open {name}: {error}"),
        }
    }
    panic!("could not connect to {name}");
}

fn snapshot(generation: u64, preedit: &str, highlighted: usize, overlay: bool) -> CandidateSnapshot {
    CandidateSnapshot {
        generation,
        preedit: preedit.to_owned(),
        caret: preedit.len(),
        candidates: vec![
            "你好".to_owned(),
            "拟好".to_owned(),
            "你".to_owned(),
            "尼".to_owned(),
            "泥".to_owned(),
            "逆".to_owned(),
            "呢".to_owned(),
            "腻".to_owned(),
            "妮".to_owned(),
        ],
        highlighted,
        page: 0,
        total_pages: Some(3),
        anchor_x: 240,
        anchor_y: 240,
        mode: UiMode {
            chinese: true,
            full_width: false,
        },
        theme: UiTheme::daylight(),
        overlay: overlay.then(|| ConfirmOverlay {
            original: "printnihao".to_owned(),
            converted: "print你好".to_owned(),
            hint: "Esc 保留英文".to_owned(),
            expires_ms: 500,
        }),
    }
}
