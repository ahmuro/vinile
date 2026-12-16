//! A private, silent PipeWire sink for tests; it disappears when this process exits.
//! Usage: null_sink [NAME]   (default vinile-check-sink)
use pipewire as pw;
use pw::properties::properties;

fn main() {
    let name = std::env::args().nth(1).unwrap_or_else(|| "vinile-check-sink".into());
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).unwrap();
    let context = pw::context::ContextRc::new(&mainloop, None).unwrap();
    let core = context.connect_rc(None).unwrap();
    let _node: pw::node::Node = core
        .create_object(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => name.as_str(),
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
