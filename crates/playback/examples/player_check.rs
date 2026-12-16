//! Headless check of the player engine: plays files into a private, silent PipeWire sink (so the
//! speakers and other apps are untouched) and prints every player event with a timestamp.
//!
//! Usage: player_check [--sink NAME] [--real] [--seek-first SECS_BEFORE_END] [--quit-after SECS]
//!                     [--script "T:cmd[ arg];…"] <files…>
//!   --sink        name of the private sink to create and play into (default vinile-check-sink)
//!   --real        play to the default device instead (audible!)
//!   --external-sink NAME  play into this sink without creating it (one run by `null_sink NAME`,
//!                 which a test can stop to unplug it)
//!   --tail N      play the first 3 s of every track, then jump to N s before its end (short runs
//!                 that still cross every track boundary)
//!   --script      timed commands: next, prev, pause, play, stop, seek S, seekby S, shuffle on|off,
//!                 repeat off|all|one, playnext I, queue I, clear, pauseonloss on|off
//!                 (I = index into the file list)
//!   --dump-out    write the decoded reference of each file to DIR/<index>.raw
use std::path::PathBuf;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::properties::properties;
use vinile_playback::engine::{Command, Player, PlayerConfig, PlayerEvent};
use vinile_playback::output::OutputConfig;
use vinile_playback::queue::{QueueItem, Repeat};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RUST_LOG").unwrap_or("warn".into())).init();
    let mut args = std::env::args().skip(1);
    let mut sink = "vinile-check-sink".to_string();
    let mut real = false;
    let mut external = false;
    let mut tail: Option<f64> = None;
    let mut gain_db: Option<f32> = None;
    let mut quit_after = 600.0;
    let mut script = String::new();
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--sink" => sink = args.next().unwrap(),
            "--real" => real = true,
            "--external-sink" => {
                sink = args.next().unwrap();
                external = true;
            }
            "--tail" => tail = Some(args.next().unwrap().parse()?),
            "--gain-db" => gain_db = Some(args.next().unwrap().parse()?),
            "--quit-after" => quit_after = args.next().unwrap().parse()?,
            "--script" => script = args.next().unwrap(),
            _ => files.push(PathBuf::from(a)),
        }
    }
    if !real && !external {
        let name = sink.clone();
        std::thread::spawn(move || null_sink(&name));
        std::thread::sleep(Duration::from_millis(400));
    }
    let items: Vec<QueueItem> =
        files.iter().enumerate().map(|(i, p)| QueueItem { track_id: i as i64, path: p.clone() }).collect();
    let player = Player::start(PlayerConfig {
        output: OutputConfig { target: (!real).then(|| sink.clone()), node_name: Some("vinile-check".into()) },
        resolver: None,
        gain: gain_db.map(|db| -> vinile_playback::engine::GainFn {
            let g = 10f32.powf(db / 20.0);
            std::sync::Arc::new(move |_| Some(g))
        }),
    })?;
    let t0 = Instant::now();
    let mut steps: Vec<(f64, String)> = script
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let (t, c) = s.split_once(':').expect("T:cmd");
            (t.trim().parse().unwrap(), c.trim().to_string())
        })
        .collect();
    steps.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    steps.reverse();

    player.send(Command::PlayContext { context_id: Some("check".into()), items: items.clone(), start: 0, shuffle: false });
    let mut instance = 0u32;
    let mut tailed = 0u32;
    let mut last_pos_print = 0.0;
    loop {
        let now = t0.elapsed().as_secs_f64();
        if now > quit_after {
            println!("{now:7.3}  quit (time limit)");
            break;
        }
        while steps.last().is_some_and(|(t, _)| *t <= now) {
            let (_, c) = steps.pop().unwrap();
            println!("{now:7.3}  >> {c}");
            let mut it = c.split_whitespace();
            let verb = it.next().unwrap_or("");
            let arg = it.next().unwrap_or("");
            let idx = |a: &str| items[a.parse::<usize>().unwrap()].clone();
            player.send(match verb {
                "next" => Command::Next,
                "prev" => Command::Previous,
                "pause" => Command::Pause,
                "play" => Command::Play,
                "stop" => Command::Stop,
                "seek" => Command::Seek(arg.parse()?),
                "seekby" => Command::SeekBy(arg.parse()?),
                "shuffle" => Command::SetShuffle(arg == "on"),
                "repeat" => Command::SetRepeat(match arg {
                    "all" => Repeat::All,
                    "one" => Repeat::One,
                    _ => Repeat::Off,
                }),
                "playnext" => Command::PlayNext(vec![idx(arg)]),
                "queue" => Command::AddToQueue(vec![idx(arg)]),
                "clear" => Command::ClearUpNext,
                "upnext" => Command::PlayUpNext(arg.parse()?),
                "jump" => Command::PlayUpcoming(arg.parse()?),
                "reopen" => Command::Reopen,
                "pauseonloss" => Command::SetPauseOnLoss(arg == "on"),
                "device" => Command::SetOutputDevice((arg != "default").then(|| arg.to_string())),
                "volume" => Command::SetVolume(arg.parse()?),
                other => anyhow::bail!("unknown script command {other}"),
            });
        }
        match player.events().recv_timeout(Duration::from_millis(50)) {
            Ok(ev) => {
                let now = t0.elapsed().as_secs_f64();
                match &ev {
                    PlayerEvent::TrackChanged(Some((item, info))) => {
                        println!(
                            "{now:7.3}  track #{} {} ({} {:?} {} Hz, {:.2}s, gain {:?})",
                            item.track_id,
                            item.path.file_name().unwrap().to_string_lossy(),
                            info.codec,
                            info.spec.format,
                            info.spec.rate,
                            info.duration_secs().unwrap_or(0.0),
                            info.gain_db
                        );
                        instance += 1;
                    }
                    PlayerEvent::TrackChanged(None) => println!("{now:7.3}  track (none)"),
                    PlayerEvent::StateChanged(s) => {
                        println!("{now:7.3}  state {s:?}");
                    }
                    PlayerEvent::Played(r) => println!(
                        "{now:7.3}  played #{} {:.2}s of {:.2}s, end {:?}",
                        r.item.track_id,
                        r.played_secs,
                        r.duration_secs.unwrap_or(0.0),
                        r.end
                    ),
                    PlayerEvent::QueueChanged => {
                        let q = player.queue();
                        let cur = q.current().map(|i| i.track_id);
                        let up: Vec<i64> = q.up_next().map(|i| i.track_id).collect();
                        let ctx: Vec<i64> = q.context_upcoming(6).iter().map(|i| i.track_id).collect();
                        println!("{now:7.3}  queue: current {cur:?} up-next {up:?} then {ctx:?}");
                    }
                    PlayerEvent::Seeked(p) => println!("{now:7.3}  seeked to {p:.3}s"),
                    PlayerEvent::Output(o) => println!(
                        "{now:7.3}  output: graph {} Hz, sink {:?} vol {:.2} sw-vol {} hw {} fmt {:?} → {:?}",
                        o.graph_rate,
                        o.sink.as_ref().map(|s| s.name.as_str()),
                        o.sink.as_ref().map(|s| s.volume).unwrap_or(0.0),
                        o.sink.as_ref().map(|s| s.software_volume).unwrap_or(false),
                        o.sink.as_ref().map(|s| s.hardware).unwrap_or(false),
                        o.sink.as_ref().and_then(|s| s.format),
                        o.fidelity
                    ),
                    PlayerEvent::Devices(d) => println!(
                        "{now:7.3}  devices: {:?}",
                        d.iter().map(|d| d.name.as_str()).filter(|n| n.starts_with("vinile")).collect::<Vec<_>>()
                    ),
                    PlayerEvent::Error { item, message } => {
                        println!("{now:7.3}  ERROR {:?}: {message}", item.as_ref().map(|i| i.track_id))
                    }
                    PlayerEvent::DeviceLost(l) => println!("{now:7.3}  device lost: {l:?}"),
                }
                if matches!(ev, PlayerEvent::StateChanged(vinile_playback::engine::PlayState::Stopped))
                    && steps.is_empty()
                    && now > 0.5
                {
                    // Give the capture a moment, then quit.
                    std::thread::sleep(Duration::from_millis(500));
                    let st = player.status();
                    println!("{:7.3}  stopped; showing {:?}", t0.elapsed().as_secs_f64(), st.item.map(|i| i.track_id));
                    break;
                }
            }
            Err(_) => {
                let st = player.status();
                if let (Some(n), Some(d)) = (tail, st.info.as_ref().and_then(|i| i.duration_secs()))
                    && tailed < instance && st.position_secs >= 3.0 && d - n > 3.5 {
                        tailed = instance;
                        player.send(Command::Seek(d - n));
                    }
                if st.position_secs - last_pos_print >= 2.0 || st.position_secs < last_pos_print {
                    last_pos_print = st.position_secs;
                    println!(
                        "{:7.3}  · pos {:.2}s {:?} #{:?}",
                        t0.elapsed().as_secs_f64(),
                        st.position_secs,
                        st.state,
                        st.item.map(|i| i.track_id)
                    );
                }
            }
        }
    }
    drop(player);
    Ok(())
}

/// A private, silent sink that disappears with this process (object.linger = false).
fn null_sink(name: &str) {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).unwrap();
    let context = pw::context::ContextRc::new(&mainloop, None).unwrap();
    let core = context.connect_rc(None).unwrap();
    let _node: pw::node::Node = core
        .create_object(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => name,
                "node.description" => "Vinile check (silent)",
                "media.class" => "Audio/Sink",
                "audio.position" => "[ FL FR ]",
                "object.linger" => "false",
                "node.virtual" => "true",
                "priority.session" => "0",
                "priority.driver" => "0",
            },
        )
        .unwrap();
    mainloop.run();
}
