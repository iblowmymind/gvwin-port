//! Runs the real GVWin germ (if available) until it first calls an agent.
use mesa::boot::BootDevice;
use mesa::mem::Memory;
use mesa::{Ex, Machine};

#[test]
fn germ_runs_until_first_agent_call() {
    let path = std::env::var("GVWIN_GERM").unwrap_or("/home/user/media/x21/GVWIN.GR_".into());
    let Ok(germ) = std::fs::read(&path) else {
        eprintln!("skipped: no germ at {path}");
        return;
    };
    let mut m = Machine::new(Memory::new(8192, 65536, 0, 16));
    m.load_germ(&germ).unwrap();
    m.set_boot_request(BootDevice::Disk, "");
    m.start().unwrap();
    let r = m.run(50_000_000);
    eprintln!(
        "stopped: {:?} after {} insns; pc={:#x} cb={:#x} lf={:#x} gfi={:#x} mp={} sp={} psb={:#x} running={}",
        r, m.insns, m.saved_pc, m.cb, m.lf, m.gfi, m.mp, m.sp, m.psb, m.running
    );
    assert!(m.insns > 100, "germ did not run");
    match r {
        Some(Ex::Stop(_)) => {}
        other => panic!("unexpected end state {other:?}"),
    }
}
