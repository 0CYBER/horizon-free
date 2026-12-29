fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let fds = protox::compile(["horizon/perf/v1/capture.proto"], ["proto"])?;
    prost_build::Config::new()
        .type_attribute("RedrawGap", "#[derive(serde::Serialize)]")
        .type_attribute("EventCost", "#[derive(serde::Serialize)]")
        .boxed(".horizon.perf.v1.WorstUnit.redraw_gap")
        .boxed(".horizon.perf.v1.SlowEvent.redraw_gap")
        .compile_fds(fds)?;
    Ok(())
}
