//! `vinile-gpu`: runs Discogs-EffNet, and MAEST when given that model, on the graphics card for
//! Vinile's audio analysis.
//!
//! Vinile starts it for batches of music to analyse. It is a process of its own so that a
//! graphics driver failure can't take the app down, and so its video memory is given back as
//! soon as it exits. It reads mel patches (or MAEST windows) on its input and answers with the
//! networks' outputs (see `vinile-gpu-protocol`); decoding and everything else stays in Vinile.
//! The only files it opens are the models it is given (read-only) and its cache of tuned kernels.
//!
//! Usage: `vinile-gpu --model <discogs-effnet-bsdynamic-1.onnx> --cache <dir> [--batch <n>]
//! [--maest <discogs-maest-30s-pw-2.onnx> [--maest-batch <n>]]`. It ends when its input closes.

mod effnet;
mod maest;
mod weights;

use std::collections::VecDeque;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use burn::backend::wgpu::{self as bw, RuntimeOptions, WgpuDevice, graphics::Vulkan};
use burn::cubecl::config::{CubeClRuntimeConfig, RuntimeConfig, cache::CacheConfig};
use burn::prelude::*;
use burn::tensor::TensorData;
use vinile_gpu_protocol as proto;

/// Patches per run of EffNet: enough to keep a large card busy (more gains nothing on an
/// RX 9070), small enough for a modest one: about 0.5 GB of video memory, 2.5 GB while the
/// kernels are tuned on the first start.
const DEFAULT_BATCH: usize = 128;
/// MAEST windows per run. More hardly helps (on an RX 9070: 12.8 windows/s one at a time,
/// 14.0 eight at a time) and costs much more memory (0.8 GB against 2.9 GB once tuned; 2.9
/// against 5.7 GB while tuning on the first start).
const DEFAULT_MAEST_BATCH: usize = 1;

struct Args {
    model: PathBuf,
    cache: PathBuf,
    batch: usize,
    maest: Option<PathBuf>,
    maest_batch: usize,
}

fn args() -> Result<Args, String> {
    let mut a = std::env::args().skip(1);
    let (mut model, mut cache, mut batch, mut maest, mut maest_batch) = (None, None, DEFAULT_BATCH, None, DEFAULT_MAEST_BATCH);
    while let Some(k) = a.next() {
        let mut v = || a.next().ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--model" => model = Some(PathBuf::from(v()?)),
            "--cache" => cache = Some(PathBuf::from(v()?)),
            "--batch" => batch = v()?.parse().map_err(|_| "--batch needs a number")?,
            "--maest" => maest = Some(PathBuf::from(v()?)),
            "--maest-batch" => maest_batch = v()?.parse().map_err(|_| "--maest-batch needs a number")?,
            _ => return Err(format!("unknown argument {k}")),
        }
    }
    Ok(Args {
        model: model.ok_or("--model is missing")?,
        cache: cache.ok_or("--cache is missing")?,
        batch: batch.clamp(1, 1024),
        maest,
        maest_batch: maest_batch.clamp(1, 64),
    })
}

/// Below the app's own threads: feeding the card takes little processor time, and it should
/// never compete with what you are doing. (Not the idle class: starved of all time, it would
/// look hung to Vinile.)
fn lower_priority() {
    // SAFETY: plain syscalls on the calling thread, before any other thread exists, so every
    // thread started later inherits them.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0 as libc::c_long, IOPRIO_CLASS_IDLE << 13);
    }
}

/// Keep tuned and compiled kernels in Vinile's cache, so only the first start tunes them.
fn configure_cache(dir: PathBuf) {
    let mut c = CubeClRuntimeConfig::default();
    c.environment.path = CacheConfig::Directory(dir);
    c.compilation.cache = true;
    CubeClRuntimeConfig::set(c);
}

/// A graphics card reached through Vulkan; software renderers don't count. The reason it
/// gives is for people; the details go to stderr (Vinile's log).
fn open_device(batch: usize) -> Result<(Device, proto::Hello), String> {
    let setup = bw::try_init_setup::<Vulkan>(&WgpuDevice::default(), RuntimeOptions::default()).map_err(|e| {
        eprintln!("vinile-gpu: {e}");
        "no graphics card with Vulkan was found".to_string()
    })?;
    let info = setup.adapter.get_info();
    if info.device_type == bw::wgpu::DeviceType::Cpu {
        return Err(format!("only a software renderer was found ({})", info.name));
    }
    let hello = proto::Hello {
        name: info.name.clone(),
        kind: format!("{:?}", info.device_type),
        driver: format!("{} {}", info.driver, info.driver_info).trim().to_string(),
        batch,
        maest: 0,
    };
    let device = bw::try_init_device(setup, RuntimeOptions::default()).map_err(|e| {
        eprintln!("vinile-gpu: {e}");
        format!("{} could not be used", info.name)
    })?;
    Ok((Device::from(device), hello))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    EffNet,
    Maest,
}

impl Kind {
    /// Floats in one unit of input (a patch, a window).
    fn input(self) -> usize {
        match self {
            Kind::EffNet => proto::PATCH,
            Kind::Maest => proto::MAEST_WINDOW,
        }
    }

    /// Floats per unit in each output, in the order the result carries them.
    fn outputs(self) -> &'static [usize] {
        match self {
            Kind::EffNet => &[proto::STYLES, proto::EMBEDDING],
            Kind::Maest => &[proto::MAEST_DIM],
        }
    }

    fn result_tag(self) -> u32 {
        match self {
            Kind::EffNet => proto::RESULT,
            Kind::Maest => proto::RESULT_MAEST,
        }
    }
}

struct Run {
    id: u64,
    kind: Kind,
    n: usize,
    input: Vec<f32>,
    /// Units through the network so far.
    done: usize,
    outputs: Vec<Vec<f32>>,
}

/// Runs from the input, until it closes. MAEST runs only when MAEST is loaded.
fn read_runs(maest: bool) -> Receiver<Run> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut input = BufReader::with_capacity(1 << 20, std::io::stdin().lock());
        loop {
            let (kind, p) = match proto::read_frame(&mut input) {
                Ok(Some((proto::RUN, p))) => (Kind::EffNet, p),
                Ok(Some((proto::RUN_MAEST, p))) if maest => (Kind::Maest, p),
                Ok(Some((tag, _))) => {
                    eprintln!("vinile-gpu: unexpected message {tag:#x}");
                    continue;
                }
                Ok(None) => break,
                Err(e) => {
                    eprintln!("vinile-gpu: reading input: {e}");
                    break;
                }
            };
            let Ok((id, n, data)) = proto::split_header(&p) else { break };
            let max = if kind == Kind::EffNet { proto::MAX_PATCHES } else { proto::MAX_WINDOWS };
            if n > max || data.len() != n * kind.input() * 4 {
                eprintln!("vinile-gpu: malformed run {id}");
                break;
            }
            let outputs = kind.outputs().iter().map(|k| Vec::with_capacity(n * k)).collect();
            let run = Run { id, kind, n, input: proto::to_floats(data), done: 0, outputs };
            if tx.send(run).is_err() {
                break;
            }
        }
    });
    rx
}

/// For Vinile's tests of its fallback: `VINILE_GPU_TEST=crash:N` (abort after N results),
/// `hang:N` (stop answering after N), `wrong` (results that don't match the processor's),
/// `wrong-maest` (only MAEST's).
#[derive(Clone, Copy)]
enum TestFault {
    None,
    Crash(usize),
    Hang(usize),
    Wrong,
    WrongMaest,
}

fn test_fault() -> TestFault {
    let v = std::env::var("VINILE_GPU_TEST").unwrap_or_default();
    let n = |s: &str| s.parse().unwrap_or(0);
    match v.split_once(':') {
        Some(("crash", k)) => TestFault::Crash(n(k)),
        Some(("hang", k)) => TestFault::Hang(n(k)),
        _ if v == "wrong" => TestFault::Wrong,
        _ if v == "wrong-maest" => TestFault::WrongMaest,
        _ => TestFault::None,
    }
}

/// A batch of inputs in, each output for the batch out.
type Forward<'a> = Box<dyn Fn(Vec<f32>) -> std::io::Result<Vec<Vec<f32>>> + 'a>;

/// One network with its batch size.
struct Net<'a> {
    batch: usize,
    forward: Forward<'a>,
}

fn to_vec(t: Tensor<2>) -> std::io::Result<Vec<f32>> {
    t.into_data().try_into_vec::<f32>().map_err(|e| std::io::Error::other(format!("{e:?}")))
}

/// Units from as many queued runs of one kind as fit go through the network together (the
/// rest of the batch is zeros), so the card works on full batches of a fixed size (kernels
/// are tuned per size) while the app sends tracks one after another.
fn run_batch(queue: &mut VecDeque<Run>, net: &Net, kind: Kind) -> std::io::Result<()> {
    let unit = kind.input();
    let mut input = vec![0f32; net.batch * unit];
    // (queue index, units) taken into this batch.
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut used = 0;
    for (i, r) in queue.iter().enumerate() {
        if used == net.batch {
            break;
        }
        let k = (r.n - r.done).min(net.batch - used);
        input[used * unit..(used + k) * unit].copy_from_slice(&r.input[r.done * unit..(r.done + k) * unit]);
        parts.push((i, k));
        used += k;
    }
    if used == 0 {
        return Ok(());
    }
    let outs = (net.forward)(input)?;
    let mut at = 0;
    for (i, k) in parts {
        let r = &mut queue[i];
        for ((dst, src), w) in r.outputs.iter_mut().zip(&outs).zip(kind.outputs()) {
            dst.extend_from_slice(&src[at * w..(at + k) * w]);
        }
        r.done += k;
        at += k;
    }
    Ok(())
}

/// EffNet runs go first (a track's moods wait on them); MAEST windows fill the time between.
fn serve(effnet: &Net, maest: Option<&Net>, runs: Receiver<Run>, out: &mut impl Write) -> std::io::Result<()> {
    let fault = test_fault();
    let mut answered = 0usize;
    let mut queues: [VecDeque<Run>; 2] = [VecDeque::new(), VecDeque::new()];
    let push = |queues: &mut [VecDeque<Run>; 2], r: Run| queues[usize::from(r.kind == Kind::Maest)].push_back(r);
    loop {
        if queues.iter().all(VecDeque::is_empty) {
            match runs.recv() {
                Ok(r) => push(&mut queues, r),
                Err(_) => return Ok(()),
            }
        }
        while let Ok(r) = runs.try_recv() {
            push(&mut queues, r);
        }
        let (kind, net) = match maest {
            Some(m) if queues[0].is_empty() => (Kind::Maest, m),
            _ => (Kind::EffNet, effnet),
        };
        let queue = &mut queues[usize::from(kind == Kind::Maest)];
        run_batch(queue, net, kind)?;
        while queue.front().is_some_and(|r| r.done == r.n) {
            let mut r = queue.pop_front().expect("front");
            match fault {
                TestFault::Crash(k) if answered >= k => std::process::abort(),
                TestFault::Hang(k) if answered >= k => loop {
                    std::thread::park();
                },
                TestFault::Wrong => r.outputs[0].iter_mut().for_each(|s| *s = 1.0 - *s),
                TestFault::WrongMaest if kind == Kind::Maest => r.outputs[0].iter_mut().for_each(|s| *s = 1.0 - *s),
                _ => {}
            }
            let header = proto::run_header(r.id, r.n);
            let mut parts: Vec<&[u8]> = vec![&header];
            parts.extend(r.outputs.iter().map(|o| proto::as_bytes(o)));
            proto::write_frame(out, kind.result_tag(), &parts)?;
            answered += 1;
        }
    }
}

fn main() {
    lower_priority();
    let args = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("vinile-gpu: {e}");
            std::process::exit(2);
        }
    };
    configure_cache(args.cache);
    let mut out = BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
    let unavailable = |out: &mut BufWriter<_>, why: String| -> ! {
        eprintln!("vinile-gpu: {why}");
        let _ = proto::write_frame(out, proto::UNAVAILABLE, &[why.as_bytes()]);
        std::process::exit(0);
    };
    let (device, mut hello) = match open_device(args.batch) {
        Ok(d) => d,
        Err(why) => unavailable(&mut out, why),
    };
    let net = match weights::load(&args.model, &device) {
        Ok(n) => n,
        Err(why) => unavailable(&mut out, why),
    };
    let maest_net = match &args.maest {
        Some(path) => match weights::load_maest(path, &device) {
            Ok(n) => Some(n),
            Err(why) => unavailable(&mut out, why),
        },
        None => None,
    };
    if maest_net.is_some() {
        hello.maest = args.maest_batch;
    }

    let (batch, maest_batch) = (args.batch, args.maest_batch);
    let effnet = Net {
        batch,
        forward: Box::new(|input| {
            let (styles, embeddings) = net.forward(Tensor::<3>::from_data(TensorData::new(input, [batch, 128, 96]), &device));
            Ok(vec![to_vec(styles)?, to_vec(embeddings)?])
        }),
    };
    let maest = maest_net.as_ref().map(|m| Net {
        batch: maest_batch,
        forward: Box::new(|input| {
            let x = Tensor::<3>::from_data(TensorData::new(input, [maest_batch, proto::MAEST_FRAMES, 96]), &device);
            Ok(vec![to_vec(m.embed(x))?])
        }),
    });

    if proto::write_frame(&mut out, proto::HELLO, &[&hello.encode()]).is_err() {
        return;
    }
    if let Err(e) = serve(&effnet, maest.as_ref(), read_runs(maest.is_some()), &mut out)
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        eprintln!("vinile-gpu: {e}");
        std::process::exit(1);
    }
}
