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
    let mut r = None;
    let mut last_mp = 0;
    if let Some(target) = std::env::var("GVWIN_UNTIL_MP").ok().and_then(|s| s.parse::<u16>().ok()) {
        let start: u64 = std::env::var("GVWIN_RING_FROM").ok().and_then(|s| s.parse().ok()).unwrap_or(12_000_000);
        while m.insns < start { m.run(start - m.insns); }
        let mut ring = std::collections::VecDeque::new();
        while m.mp != target {
            let (cb, pc) = (m.cb, m.pc);
            let w = m.mem.peek(cb + (pc as u32 >> 1)).unwrap_or(0);
            let w2 = m.mem.peek(cb + (pc as u32 >> 1) + 1).unwrap_or(0);
            let bytes = [(w >> 8) as u8, w as u8, (w2 >> 8) as u8, w2 as u8];
            let b = &bytes[(pc & 1) as usize..];
            ring.push_back(format!("R gfi={:#x} cb={cb:#x} pc={pc:#x} op={:02x} {:02x} {:02x} stk={:04x?}", m.gfi, b[0], b[1], b[2], &m.stack[..m.sp]));
            if ring.len() > 3000 { ring.pop_front(); }
            if m.run(1).is_some() { break; }
        }
        for l in ring { eprintln!("{l}"); }
        return;
    }
    let secs: u64 = std::env::var("GVWIN_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let t0 = std::time::Instant::now();
    for i in 0.. {
        if (secs == 0 && i >= 200) || (secs > 0 && t0.elapsed().as_secs() >= secs) {
            break;
        }
        r = m.run(1_000_000);
        if m.mp != last_mp {
            eprintln!("MP {} at insn {}", m.mp, m.insns);
            last_mp = m.mp;
        }
        if r.is_some() {
            break;
        }
    }
    if std::env::var_os("GVWIN_SAMPLE").is_some() {
        let mut h = std::collections::HashMap::<(u32, u16, u16), u32>::new();
        for _ in 0..200_000 {
            m.run(1);
            *h.entry((m.cb, m.saved_pc, m.gfi)).or_default() += 1;
        }
        let mut v: Vec<_> = h.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        for ((cb, pc, gfi), n) in v.iter().take(40) {
            eprintln!("cb={cb:#x} pc={pc:#x} gfi={gfi:#x} n={n} running={}", m.running);
        }
        for _ in 0..120 {
            let (cb, pc) = (m.cb, m.pc);
            let w = m.mem.peek(cb + (pc as u32 >> 1)).unwrap_or(0);
            let w2 = m.mem.peek(cb + (pc as u32 >> 1) + 1).unwrap_or(0);
            let bytes = [(w >> 8) as u8, w as u8, (w2 >> 8) as u8, w2 as u8];
            let b = &bytes[(pc & 1) as usize..];
            eprintln!("T cb={cb:#x} pc={pc:#x} op={:02x} {:02x} {:02x} sp={} stk={:04x?} lf={:#x}", b[0], b[1], b[2], m.sp, &m.stack[..m.sp], m.lf);
            m.run(1);
        }
        eprintln!("io_region={:#x} mds={:#x} va120: {:04x?}", m.mem.io_region_va(), m.mds, (0x118..0x130).map(|a| m.mem.peek(a).unwrap_or(0xdead)).collect::<Vec<_>>());
        eprintln!("psb={:#x} wp={:#x} wdc={} xts={}", m.psb, m.wp, m.wdc, m.xts);
    }
    if let Ok(path) = std::env::var("GVWIN_SCREENSHOT") {
        let mut words = Vec::new();
        m.mem.display_words(&mut words);
        let wpl = (w as usize + 15) / 16;
        let mut out = format!("P5 {} {} 255\n", w, h).into_bytes();
        for y in 0..h as usize {
            for x in 0..w as usize {
                let wv = words.get(y * wpl + x / 16).copied().unwrap_or(0).swap_bytes();
                let bit = (wv >> (15 - (x % 16))) & 1;
                out.push(if bit != 0 { 0 } else { 255 });
            }
        }
        std::fs::write(&path, out).unwrap();
    }
    let reads = m.agents.as_mut().map(|a| a.as_any().downcast_mut::<GuamAgents>().map(|g| (g.disk.reads, g.disk.writes))).flatten();
    eprintln!("end: {:?} insns={} mp={} running={} pc={:#x} cb={:#x} disk={:?}", r, m.insns, m.mp, m.running, m.saved_pc, m.cb, reads);
}
