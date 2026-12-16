//! Spike: play a file through a native PipeWire stream opened at the file's own rate and format,
//! and report which rate the graph actually runs at (i.e. whether PipeWire resamples).
//!
//! Usage: pw_play <file> [--seconds N] [--null-sink] [--force-rate]
//!   --null-sink   create a private, silent virtual sink (removed on exit) and play into it
//!   --force-rate  set node.force-rate on the stream (asks the graph to switch even when the rate
//!                 is not in clock.allowed-rates)
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use spa::param::audio::{AudioFormat, AudioInfoRaw};
use spa::pod::Pod;

use vinile_playback::decode::{Decoder, DecoderOptions, PcmFormat};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().expect("file"));
    let mut seconds = 5u64;
    let mut null_sink = false;
    let mut force_rate = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--seconds" => seconds = args.next().unwrap().parse()?,
            "--null-sink" => null_sink = true,
            "--force-rate" => force_rate = true,
            _ => anyhow::bail!("unknown arg {a}"),
        }
    }

    let mut dec = Decoder::open(&path, DecoderOptions::default())?;
    let info = dec.info().clone();
    let spec = info.spec;
    let frame_bytes = spec.frame_bytes();
    println!(
        "source: {} {:?} {} Hz {} ch, {} bit",
        info.codec,
        spec.format,
        spec.rate,
        spec.channels,
        info.bits_per_sample.map(|b| b.to_string()).unwrap_or("float".into())
    );

    // Decoder thread → lock-free ring buffer (~1 s) → realtime process callback.
    let cap = (spec.rate as usize * frame_bytes).next_power_of_two();
    let (mut prod, mut cons) = rtrb::RingBuffer::<u8>::new(cap);
    std::thread::spawn(move || {
        let mut block = Vec::with_capacity(1 << 16);
        loop {
            block.clear();
            match dec.next_block(&mut block) {
                Ok(Some(_)) => {}
                _ => break,
            }
            let mut off = 0;
            while off < block.len() {
                let n = prod.slots().min(block.len() - off);
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let mut chunk = prod.write_chunk_uninit(n).unwrap();
                let (a, b) = chunk.as_mut_slices();
                let la = a.len();
                for (d, s) in a.iter_mut().zip(&block[off..off + la]) {
                    d.write(*s);
                }
                for (d, s) in b.iter_mut().zip(&block[off + la..off + n]) {
                    d.write(*s);
                }
                unsafe { chunk.commit_all() };
                off += n;
            }
        }
    });

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    // Optional private null sink; object.linger=false → destroyed when we disconnect.
    let sink_name = "vinile-spike-sink";
    let _sink: Option<pw::node::Node> = if null_sink {
        Some(core.create_object::<pw::node::Node>(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => sink_name,
                "node.description" => "Vinile spike (silent)",
                "media.class" => "Audio/Sink",
                "audio.position" => "[ FL FR ]",
                "object.linger" => "false",
                "node.virtual" => "true",
                "priority.session" => "0",
                "priority.driver" => "0",
            },
        )?)
    } else {
        None
    };

    let rate_str = format!("1/{}", spec.rate);
    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Music",
        *pw::keys::APP_NAME => "Vinile",
        *pw::keys::NODE_NAME => "vinile",
        "node.rate" => rate_str.as_str(),
    };
    if force_rate {
        props.insert("node.force-rate", "0");
    }
    if null_sink {
        props.insert("target.object", sink_name);
    }

    let stream = pw::stream::StreamBox::new(&core, "vinile-playback", props)?;

    let underruns = Rc::new(Cell::new(0u64));
    let ur = underruns.clone();
    let _listener = stream
        .add_local_listener_with_user_data(())
        .state_changed(|_, _, old, new| println!("stream state: {old:?} -> {new:?}"))
        .param_changed(|_, _, id, pod| {
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Some(pod) = pod else { return };
            let mut f = AudioInfoRaw::new();
            if f.parse(pod).is_ok() {
                println!("negotiated stream format: {:?} {} Hz {} ch", f.format(), f.rate(), f.channels());
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let data = &mut datas[0];
            let mut written = 0;
            if let Some(slice) = data.data() {
                let want = (slice.len() / frame_bytes) * frame_bytes;
                let avail = (cons.slots() / frame_bytes) * frame_bytes;
                let n = want.min(avail);
                if n > 0 {
                    let chunk = cons.read_chunk(n).unwrap();
                    let (a, b) = chunk.as_slices();
                    slice[..a.len()].copy_from_slice(a);
                    slice[a.len()..a.len() + b.len()].copy_from_slice(b);
                    chunk.commit_all();
                }
                if n < want {
                    // Underrun (or end of file): fill with silence.
                    slice[n..want].fill(0);
                    ur.set(ur.get() + 1);
                }
                written = want;
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = frame_bytes as _;
            *chunk.size_mut() = written as _;
        })
        .register()?;

    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(match spec.format {
        PcmFormat::S16 => AudioFormat::S16LE,
        PcmFormat::S32 => AudioFormat::S32LE,
        PcmFormat::F32 => AudioFormat::F32LE,
    });
    audio_info.set_rate(spec.rate);
    audio_info.set_channels(spec.channels as u32);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    audio_info.set_position(position);
    let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: audio_info.into(),
        }),
    )?
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&values).unwrap()];

    stream.connect(
        spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::AUTOCONNECT
            | pw::stream::StreamFlags::MAP_BUFFERS
            | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;

    // Report the graph clock once per second, quit after `seconds`.
    let ticks = Rc::new(Cell::new(0u64));
    let weak = mainloop.downgrade();
    let stream_ptr: *const pw::stream::Stream = &*stream;
    let timer = mainloop.loop_().add_timer(move |_| {
        let stream = unsafe { &*stream_ptr };
        if let Ok(t) = stream.time() {
            let r = t.rate();
            let graph_rate = r.denom.checked_div(r.num).unwrap_or(0);
            let verdict = if graph_rate == spec.rate { "MATCH (no resampling)" } else { "RESAMPLED" };
            println!("graph clock: {graph_rate} Hz, file: {} Hz → {verdict}; underruns {}", spec.rate, underruns.get());
        }
        ticks.set(ticks.get() + 1);
        if ticks.get() >= seconds
            && let Some(ml) = weak.upgrade() {
                ml.quit();
            }
    });
    timer.update_timer(Some(Duration::from_millis(1000)), Some(Duration::from_millis(1000)));

    mainloop.run();
    Ok(())
}
