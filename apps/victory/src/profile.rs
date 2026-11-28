//! `victory profile`: what this machine is and what a run takes from it
//! (`victory_gpu::profile`), written to `machine-profile.json` in the cache
//! folder so that a run's choices can be compared with the machine's facts.

use anyhow::{Context, Result};

pub fn run(json: bool, gpu_check: bool) -> Result<()> {
    use victory_hle::profile;
    // With a device of its own: what Direct3D 12 says the adapter can do.
    let machine = profile::machine::gather(true);
    let picks = profile::describe(&machine);
    let text = machine.to_json(&picks).pretty();
    let cfg = victory_core::Config::load()?;
    std::fs::create_dir_all(&cfg.cache_dir).with_context(|| format!("making {}", cfg.cache_dir.display()))?;
    let file = cfg.cache_dir.join("machine-profile.json");
    std::fs::write(&file, &text).with_context(|| format!("writing {}", file.display()))?;
    if json {
        print!("{text}");
    } else {
        print!("{}", machine.summary(&picks));
        println!("written   {}", file.display());
    }
    if gpu_check {
        println!("gpu check {}", victory_hle::usage::gpu_check(2.0));
    }
    Ok(())
}
