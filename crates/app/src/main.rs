//! Workmate: a holographic desktop pet that keeps your work context and runs quests for you.
//!
//! `workmate` starts the app. `workmate mcp` runs the journal's MCP server on stdio and
//! `workmate computer` the computer-use one; the agent starts those itself, you never need to.
//! `workmate serve` runs it as a server other devices connect to (see `run_link_command`).

mod credentials;
mod ear;
mod hub;
mod icons;
mod meeting;
mod pet;
mod remote;
mod theme;
mod sprite;
mod totems;
mod ui;

use rune::{
    App, AppSpec, Availability, OverlayInput, OverlayOptions, OverlayPlacement, OverlaySpec, Tray, TrayEvent, TrayIcon,
    TrayItem, TraySpec, Tx,
};
use workmate_core::{journal::Journal, mcp, paths};

use ui::{Surface, Tab, Ui};

/// Flags of Rune's built-in headless tooling; with any of them the app renders without touching
/// the user's data, the agent or the desktop.
const HEADLESS_FLAGS: &[&str] =
    &["--snap", "--tree", "--script", "--list-scenes", "--list-windows", "--trace", "--strip", "--video", "--html", "--desktop", "--frames"];

fn run_mcp() -> std::process::ExitCode {
    let journal = match Journal::open(&paths::journal_path()) {
        Ok(journal) => journal,
        Err(e) => {
            eprintln!("workmate mcp: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match mcp::serve(&journal, std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("workmate mcp: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Whether this build can run `workmate computer`.
pub const COMPUTER_USE_BUILT: bool = cfg!(feature = "computer-use");

#[cfg(feature = "computer-use")]
fn run_computer(args: &[String]) -> std::process::ExitCode {
    // `workmate computer timings [file]`: where the time of each screen step went.
    if args.first().map(String::as_str) == Some("timings") {
        return match workmate_computer::timings(args.get(1).map(std::path::Path::new)) {
            Ok(table) => {
                println!("{table}");
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("workmate computer: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    match workmate_computer::serve(
        std::io::BufReader::new(std::io::stdin()),
        std::io::stdout().lock(),
    ) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("workmate computer: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "computer-use"))]
fn run_computer(_args: &[String]) -> std::process::ExitCode {
    eprintln!(
        "workmate computer: this build has no computer use; rebuild with --features computer-use"
    );
    std::process::ExitCode::FAILURE
}

/// The commands that set up and run the link between devices. `None` when `args` is not one.
///
/// - `workmate serve [--listen ADDRESS]`: run as the server, with no window.
/// - `workmate sync`: what a desktop's SSH session runs on the server.
/// - `workmate invite`: on the server, make a code that lets one device in over WebSocket.
/// - `workmate link ADDRESS [CODE]` and `workmate unlink`: on a desktop, name the server.
/// - `workmate devices` and `workmate revoke DEVICE`: who is known, and taking access away.
fn run_link_command(args: &[String]) -> Option<Result<(), String>> {
    let journal = || Journal::open(&paths::journal_path()).map_err(|e| e.to_string());
    let settings = paths::settings_path();
    Some(match args.first().map(String::as_str)? {
        "serve" => (|| {
            let listen = match args.get(1).map(String::as_str) {
                None => None,
                Some("--listen") => Some(args.get(2).ok_or("--listen needs an address, such as 127.0.0.1:8787")?.as_str()),
                Some(other) => return Err(format!("unknown option {other}")),
            };
            let hub = hub::install_serving();
            hub.start_agent();
            hub.start_clock();
            remote::serve(&hub, listen)?;
            eprintln!("workmate: serving. Desktops with SSH access link with: workmate link ssh://{}@<this host>", std::env::var("USER").unwrap_or_else(|_| "you".into()));
            if let Some(address) = listen {
                eprintln!("workmate: listening for WebSocket connections on {address}. Put TLS in front of it, and invite a device with: workmate invite");
            }
            loop {
                std::thread::park();
            }
        })(),
        "sync" => remote::bridge(),
        "invite" => journal().and_then(|journal| {
            let code = workmate_core::link::invite(&journal, workmate_core::now_ms())?;
            println!("{code}");
            eprintln!("On the device to let in, within a day, run: workmate link wss://<this server's address> {code}");
            Ok(())
        }),
        "link" => (|| {
            let address = args.get(1).ok_or("say where the server is: workmate link ssh://you@your-server, or workmate link wss://your-server/path CODE")?;
            remote::parse_address(address)?;
            let journal = journal()?;
            workmate_core::mirror::set_note(&journal, "invite", args.get(2).map_or("", String::as_str))?;
            let mut all = workmate_core::settings::Settings::load(&settings);
            all.sync_server = address.trim().to_owned();
            all.save(&settings).map_err(|e| e.to_string())?;
            println!("Linked to {address}. Workmate connects the next time it starts.");
            Ok(())
        })(),
        "unlink" => (|| {
            let mut all = workmate_core::settings::Settings::load(&settings);
            all.sync_server.clear();
            all.save(&settings).map_err(|e| e.to_string())?;
            println!("No longer linked to a server. What was shared so far stays on this device.");
            Ok(())
        })(),
        "devices" => journal().and_then(|journal| {
            let me = workmate_core::mirror::device_id(&journal)?;
            for (id, name, kind) in workmate_core::mirror::devices(&journal) {
                println!("{id}  {name} ({kind}){}", if id == me { ", this device" } else { "" });
            }
            Ok(())
        }),
        "revoke" => journal().and_then(|journal| {
            let device = args.get(1).ok_or("say which device: workmate revoke DEVICE (see workmate devices)")?;
            match workmate_core::link::revoke(&journal, device)? {
                true => println!("{device} can no longer connect over WebSocket. Restart the server to drop it if it is connected now."),
                false => println!("{device} had no WebSocket access to take away."),
            }
            Ok(())
        }),
        _ => return None,
    })
}

fn on_hotkey(ui: &mut Ui, _: &mut Tx) {
    ui.hub.toggle_companion();
}

fn on_talk(ui: &mut Ui, event: rune::GlobalShortcutEvent, _: &mut Tx) {
    ear::talk(&ui.hub, event.phase == rune::ShortcutPhase::Pressed);
}

fn on_quit(ui: &mut Ui, _: &mut Tx) {
    ui.hub.shutdown();
}

/// If the desktop cannot show overlays (GNOME on Wayland has no layer-shell), the console window
/// becomes the whole app.
fn on_companion_availability(ui: &mut Ui, availability: Availability, _: &mut Tx) {
    if availability == Availability::Unavailable {
        eprintln!("workmate: this desktop cannot show the pet overlay; opening the console window instead");
        ui.hub.open_console();
    }
}

/// A 44×44 tray glyph: two horns over a dot.
fn tray_icon() -> TrayIcon {
    const SIZE: u32 = 44;
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    let dist_to_segment = |p: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        let (abx, aby) = (b.0 - a.0, b.1 - a.1);
        let t = (((p.0 - a.0) * abx + (p.1 - a.1) * aby) / (abx * abx + aby * aby)).clamp(0.0, 1.0);
        ((p.0 - a.0 - t * abx).powi(2) + (p.1 - a.1 - t * aby).powi(2)).sqrt()
    };
    for y in 0..SIZE {
        for x in 0..SIZE {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let horns = dist_to_segment(p, (17.0, 26.0), (10.0, 5.0)).min(dist_to_segment(p, (27.0, 26.0), (34.0, 5.0)));
            let head = ((p.0 - 22.0).powi(2) + (p.1 - 31.0).powi(2)).sqrt() - 8.0;
            let coverage = (2.2 - horns).clamp(0.0, 1.0).max((1.0 - head).clamp(0.0, 1.0));
            let i = ((y * SIZE + x) * 4) as usize;
            pixels[i..i + 4].copy_from_slice(&[240, 240, 240, (coverage * 255.0) as u8]);
        }
    }
    TrayIcon::rgba(SIZE, SIZE, pixels).template(true)
}

fn start_tray(hub: std::sync::Arc<hub::Hub>) -> Option<Tray> {
    let spec = TraySpec::new("dev.workmate.tray", "Workmate", tray_icon()).tooltip("Workmate").menu(vec![
        TrayItem::action("quest", "Quest bar"),
        TrayItem::action("console", "Console"),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit Workmate"),
    ]);
    let tray = Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => hub.toggle_companion(),
        TrayEvent::Menu(id) => match id.as_str() {
            "quest" => hub.toggle_companion(),
            "console" => hub.open_console(),
            "quit" => {
                if let Some(console) = hub.console() {
                    console.quit();
                }
            }
            _ => {}
        },
        _ => {}
    });
    tray.map_err(|e| eprintln!("workmate: no tray icon: {e}")).ok()
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("mcp") {
        return run_mcp();
    }
    if args.first().map(String::as_str) == Some("sprites") {
        // `workmate sprites DIR [SCALE]`: the pets as PNG files, for a website or a press kit.
        let dir = std::path::PathBuf::from(args.get(1).map_or("sprites", String::as_str));
        let scale = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
        return match sprite::export(&dir, scale) {
            Ok(count) => {
                println!("wrote {count} sprites to {}", dir.display());
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("workmate sprites: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("computer") {
        return run_computer(&args[1..]);
    }
    if let Some(done) = run_link_command(&args) {
        return match done {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("workmate {}: {e}", args[0]);
                std::process::ExitCode::FAILURE
            }
        };
    }
    let headless = args.iter().any(|a| HEADLESS_FLAGS.contains(&a.as_str()));
    let hub = hub::install(headless);
    let hotkey = hub.session().settings.hotkey.clone();

    let spec = AppSpec::<Ui> {
        scenes: &[
            ("link", ui::demo),
            ("link-long", ui::demo_long),
            ("journal", |ui| {
                ui::demo(ui);
                ui.tab = Tab::Journal;
            }),
            ("worklog", ui::demo_worklog),
            ("sessions", |ui| { ui::demo(ui); ui.tab = Tab::Conversations; }),
            ("server", ui::demo_server),
            ("companion-server", |ui| {
                ui::demo_server(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
            }),
            ("agents", |ui| { ui::demo(ui); ui.tab = Tab::Activity; }),
            ("spaces", |ui| {
                ui::demo_spaces(ui);
                ui.tab = Tab::Spaces;
            }),
            ("setup", |ui| ui.tab = Tab::Settings),
            ("skills", |ui| ui.tab = Tab::Skills),
            ("gate", ui::demo_gate),
            ("link-work", ui::demo_work),
            ("link-first", ui::demo_first),
            ("link-draft", |ui| {
                ui::demo(ui);
                ui.input = rune::TextEdit::new("Here is the error from the build:\nerror[E0308]: mismatched types in crates/shop/src/cart.rs, expected `u32` and found `usize` on the line that adds the totals\nWhat is the smallest fix?");
            }),
            ("companion-work", |ui| {
                ui::demo_work(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
            }),
            ("companion-first", |ui| {
                ui::demo_first(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
            }),
            ("companion", |ui| {
                ui::demo(ui);
                ui.surface = Surface::Companion;
            }),
            ("companion-open", |ui| {
                ui::demo(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
            }),
            ("sheet", |ui| ui.surface = Surface::Sheet),
            ("companion-top", |ui| {
                ui::demo(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
                ui.roam.settle([900.0, 720.0], ui::PET_BOX, Some([0.15, 0.05]), 0);
            }),
            ("companion-yolo", |ui| {
                ui::demo_yolo(ui);
                ui.surface = Surface::Companion;
            }),
            ("companion-long", |ui| {
                ui::demo_long_reply(ui);
                ui.surface = Surface::Companion;
            }),
            ("companion-open-long", |ui| {
                ui::demo_long_reply(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
            }),
            ("link-long-reply", ui::demo_long_reply),
            ("companion-meeting", |ui| {
                ui::demo_meeting(ui);
                ui.surface = Surface::Companion;
            }),
            ("link-meeting", ui::demo_meeting),
            ("companion-meeting-live", |ui| {
                ui::demo_meeting_live(ui);
                ui.surface = Surface::Companion;
            }),
            ("companion-meeting-notes", |ui| {
                ui::demo_meeting_notes(ui);
                ui.surface = Surface::Companion;
                ui.open = true;
            }),
            ("link-meeting-notes", ui::demo_meeting_notes),
            ("companion-gate", |ui| {
                ui::demo_gate(ui);
                ui.surface = Surface::Companion;
            }),
        ],
        min_size: Some(ui::CONSOLE_MIN_SIZE),
        on_key: Some(ui::console_key),
        ..AppSpec::new("Workmate", ui::CONSOLE_SIZE, ui::init_console, ui::console)
    };
    let mut app = App::new(spec)
        .keep_running()
        .window_options(rune::WindowOptions::default().resizable(true).min_size(ui::CONSOLE_MIN_SIZE))
        // While the console is in front, the end of a piece of work needs no notification.
        .on_focus(|ui: &mut Ui, focused: bool, _: &mut Tx| ui::console_focus(ui, focused))
        .on_quit(on_quit);
    if !headless {
        app = app.windowless().accessory().global_shortcut_named(&hotkey, "workmate.quest-bar", "Open the Workmate quest bar", on_hotkey);
        let talk = hub.session().settings.talk_hotkey.trim().to_owned();
        if !talk.is_empty() {
            app = app.global_shortcut_hold_named(&talk, "workmate.talk", "Hold to talk to Workmate", on_talk);
        }
    }
    hub.attach_console(app.handle());

    let mut tray = None;
    if !headless {
        let companion = app.overlay(
            OverlaySpec::new("Workmate", (ui::PET_BOX[0], ui::PET_BOX[1]), ui::companion)
                .options(OverlayOptions {
                    // The whole screen, so the pet can walk and be carried anywhere; only the pet and its
                    // panels take the pointer.
                    placement: Some(OverlayPlacement::FullScreen),
                    input: OverlayInput::Regions,
                    keys: rune::KeyPolicy::OnDemand,
                    ..Default::default()
                })
                .on_key(ui::companion_key)
                .on_availability(on_companion_availability),
            Ui::new(hub.clone(), Surface::Companion),
        );
        hub.attach_companion(companion.clone());
        companion.show();
        tray = start_tray(hub.clone());
        hub.start_agent();
        hub.start_clock();
        remote::stay_connected(&hub);
        hub.start_roaming();
        meeting::watch(&hub);
    }
    app.run();
    hub.shutdown();
    drop(tray);
    std::process::ExitCode::SUCCESS
}
