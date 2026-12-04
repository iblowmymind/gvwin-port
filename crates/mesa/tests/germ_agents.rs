//! Runs the real germ with the Guam agents against a blank disk; reports the MP code reached.
use mesa::agents::{io_region_pages, AgentConfig, DisplayAgent, GuamAgents, NoHost};
use mesa::boot::BootDevice;
use mesa::mem::Memory;
use mesa::Machine;

#[test]
fn germ_with_agents_on_blank_disk() {
    let germ_path = std::env::var("GVWIN_GERM").unwrap_or("/home/user/media/x21/GVWIN.GR_".into());
    let Ok(germ) = std::fs::read(&germ_path) else { return };
    let disk = std::env::var("GVWIN_DISK").unwrap_or("/home/user/work/blank.dsk".into());
    if !std::path::Path::new(&disk).exists() {
        std::fs::write(&disk, vec![0u8; 20 << 20]).unwrap();
    }
    let (w, h) = (1024u16, 768u16);
    let dpages = DisplayAgent::pages_for(0, w, h);
    let mut m = Machine::new(Memory::new(8192, 65536, dpages, io_region_pages()));
    let cfg = AgentConfig {
        disk_path: disk.into(),
        processor_id: [0x0000, 0xaa00, 0x1234],
        display_type: 0,
        width: w,
        height: h,
        gmt_offset_secs: 0,
    };
    let agents = GuamAgents::new(&mut m, &cfg, Box::new(NoHost)).unwrap();
    m.agents = Some(Box::new(agents));
    m.load_germ(&germ).unwrap();
    m.set_boot_request(BootDevice::Disk, "");
    m.start().unwrap();
    let r = m.run(200_000_000);
    eprintln!("end: {:?} insns={} mp={} running={} pc={:#x} cb={:#x}", r, m.insns, m.mp, m.running, m.saved_pc, m.cb);
}
