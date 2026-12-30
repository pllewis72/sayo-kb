//! Sayo Pad: a desktop app for programming a SayoDevice 2x3 RGB macropad on macOS and Linux.
//! A GUI counterpart to ../sayo.py, speaking the same protocol.

mod app;
mod backup;
mod device;
mod keys;
mod model;
mod protocol;
mod script;
mod sim;
mod transport;
mod worker;

const USAGE: &str = "\
Usage: sayo-gui [options]

  (no options)        open the app and connect to the macropad
  --demo              use a simulated macropad (nothing is sent to real hardware)
  --probe             print what's on the macropad and exit (read-only, no window)
  --debug             print every USB frame to stderr
  --screenshot FILE   render the window to a PNG and exit (for docs / testing)
  --tab keys|text|scripts   tab to open first
  --key N             key selected at start
";

fn probe(debug: bool) -> Result<(), String> {
    let t = transport::open().map_err(|e| e.to_string())?;
    let mut d = device::Sayo::new(t);
    if debug {
        d.trace = Some(Box::new(|s| eprintln!("{s}")));
    }
    let st = d.read_all().map_err(|e| e.to_string())?;
    println!("{} via {}", st.name, st.desc);
    println!("model 0x{:04x}  firmware 0x{:04x}  keys {}", st.model, st.firmware, st.keys.len());
    for k in 0..st.keys.len() {
        let light = st
            .light(k, 0)
            .map(|l| {
                format!(
                    "#{:02x}{:02x}{:02x} {} {}",
                    l.rgb[0],
                    l.rgb[1],
                    l.rgb[2],
                    model::effect_name(l.effect),
                    model::trigger_name(l.trigger)
                )
            })
            .unwrap_or_default();
        println!("key {k}  L0  {:<32} {light}", st.key_action(k, 0).describe(&st.passwords));
    }
    for (i, p) in st.passwords.iter().enumerate() {
        let t = model::password_text(p);
        if !t.is_empty() {
            println!("text slot {i}: {t:?}");
        }
    }
    for (i, s) in st.scripts.iter().enumerate() {
        let code = backup::strip_zeros(s);
        if !code.is_empty() {
            println!("script slot {i}: {} bytes\n  {}", code.len(), script::disassemble(s).replace('\n', "\n  "));
        }
    }
    let empty = st.scripts.iter().filter(|s| backup::strip_zeros(s).is_empty()).count();
    println!("{} text slots, {} script slots ({} empty)", st.passwords.len(), st.scripts.len(), empty);
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut opts = app::Options { demo: false, debug: false, screenshot: None, tab: app::Tab::Keys, key: 0 };
    let mut do_probe = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--demo" => opts.demo = true,
            "--debug" => opts.debug = true,
            "--probe" => do_probe = true,
            "--screenshot" => opts.screenshot = args.next().map(Into::into),
            "--tab" => {
                opts.tab = match args.next().as_deref() {
                    Some("text") => app::Tab::Text,
                    Some("scripts") => app::Tab::Scripts,
                    _ => app::Tab::Keys,
                }
            }
            "--key" => opts.key = args.next().and_then(|n| n.parse().ok()).unwrap_or(0),
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            other => {
                eprintln!("unknown option {other:?}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if do_probe {
        if let Err(e) = probe(opts.debug) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let native = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Sayo Pad")
            .with_inner_size([1000.0, 700.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };
    let r = eframe::run_native("Sayo Pad", native, Box::new(|cc| Ok(Box::new(app::App::new(cc, opts)))));
    if let Err(e) = r {
        eprintln!("couldn't start the window: {e}");
        std::process::exit(1);
    }
}
