//! PCL raster graphics decoding (compression methods 0, 1, 2, 3).

#[derive(Clone, Debug)]
pub struct RasterState {
    pub resolution: u32,
    pub compression: u8,
    pub active: bool,
    /// left raster margin (internal units)
    pub left: i64,
    pub width: usize,
    pub height: usize,
    /// seed row for delta-row compression
    pub seed: Vec<u8>,
}

impl Default for RasterState {
    fn default() -> Self {
        RasterState { resolution: 75, compression: 0, active: false, left: 0, width: 0, height: 0, seed: Vec::new() }
    }
}

impl RasterState {
    /// Decode one transferred row and update the seed row.
    pub fn decode(&mut self, d: &[u8]) -> Vec<u8> {
        let row = match self.compression {
            1 => {
                let mut out = Vec::new();
                for p in d.chunks(2) {
                    if p.len() == 2 {
                        out.extend(std::iter::repeat(p[1]).take(p[0] as usize + 1));
                    }
                }
                out
            }
            2 => {
                let mut out = Vec::new();
                let mut i = 0;
                while i < d.len() {
                    let c = d[i] as i8;
                    i += 1;
                    if c >= 0 {
                        let n = c as usize + 1;
                        out.extend_from_slice(&d[i..(i + n).min(d.len())]);
                        i += n;
                    } else if c != -128 {
                        if let Some(&b) = d.get(i) {
                            out.extend(std::iter::repeat(b).take((1 - c as i32) as usize));
                        }
                        i += 1;
                    }
                }
                out
            }
            3 => {
                let mut out = self.seed.clone();
                let mut pos = 0usize;
                let mut i = 0;
                while i < d.len() {
                    let cmd = d[i];
                    i += 1;
                    let count = (cmd >> 5) as usize + 1;
                    let mut off = (cmd & 0x1f) as usize;
                    if off == 31 {
                        while let Some(&b) = d.get(i) {
                            i += 1;
                            off += b as usize;
                            if b != 255 {
                                break;
                            }
                        }
                    }
                    pos += off;
                    for k in 0..count {
                        let Some(&b) = d.get(i) else { break };
                        i += 1;
                        if out.len() <= pos + k {
                            out.resize(pos + k + 1, 0);
                        }
                        out[pos + k] = b;
                    }
                    pos += count;
                }
                out
            }
            _ => d.to_vec(),
        };
        self.seed = row.clone();
        row
    }
}
