//! Reads compiled shaders and root signatures: what a shader was called when the game was built, which registers it
//! uses, and where a root signature puts them.
use std::collections::BTreeMap;

fn word(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The parts of a container: four letters and the bytes.
fn parts(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let count = if data.starts_with(b"DXBC") { word(data, 28).unwrap_or(0).min(64) } else { 0 };
    (0..count as usize).filter_map(move |i| {
        let at = word(data, 32 + i * 4)? as usize;
        let size = word(data, at + 4)? as usize;
        Some((data.get(at..at + 4)?, data.get(at + 8..at + 8 + size)?))
    })
}

/// `PostProcess\TempAA.ppo`: the shader's place in the game's source tree, kept as the name of its debug file.
pub fn name(data: &[u8]) -> Option<String> {
    let (_, part) = parts(data).find(|(kind, _)| kind == b"ILDN")?;
    let size = u16::from_le_bytes([*part.get(2)?, *part.get(3)?]) as usize;
    let full = String::from_utf8_lossy(part.get(4..4 + size)?).into_owned();
    let short = full.rsplit_once("_Pdb\\").map_or(full.as_str(), |p| p.1);
    Some(short.trim_end_matches(".pdb").to_owned())
}

/// The registers a DXIL shader declares, by kind: `b` constants, `t` textures and buffers, `u` writable ones, `s` samplers.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Registers(pub Vec<(char, u32, u32)>);

impl Registers {
    pub fn read(data: &[u8]) -> Option<Self> {
        let (_, part) = parts(data).find(|(kind, _)| kind == b"PSV0")?;
        let info = word(part, 0)? as usize;
        let count = word(part, 4 + info)? as usize;
        let mut out = Vec::new();
        if count > 0 {
            let stride = word(part, 8 + info)? as usize;
            for i in 0..count {
                let at = 12 + info + i * stride;
                let (kind, space, first, last) = (word(part, at)?, word(part, at + 4)?, word(part, at + 8)?, word(part, at + 12)?);
                let letter = match kind {
                    1 => 's',
                    2 => 'b',
                    3..=5 => 't',
                    6..=9 => 'u',
                    _ => continue,
                };
                if space == 0 {
                    out.extend((first..=last.min(first + 64)).map(|r| (letter, r, kind)));
                }
            }
        }
        Some(Self(out))
    }

    pub fn has(&self, letter: char, register: u32) -> bool {
        self.0.iter().any(|r| r.0 == letter && r.1 == register)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Descriptor `offset` of the table at a root parameter.
    Table { parameter: u32, offset: u32 },
    /// An address right in the root parameter.
    Address { parameter: u32 },
    Constants { parameter: u32, count: u32 },
}

/// Where each register is, for each stage (`D3D12_SHADER_VISIBILITY`, 0 = all).
#[derive(Clone, Default, Debug)]
pub struct RootSignature {
    pub places: BTreeMap<(u32, char, u32), Place>,
    pub parameters: u32,
}

const APPEND: u32 = u32::MAX;

impl RootSignature {
    pub fn read(data: &[u8]) -> Option<Self> {
        let part = parts(data).find(|(kind, _)| kind == b"RTS0")?.1;
        let version = word(part, 0)?;
        let (count, at) = (word(part, 4)?, word(part, 8)? as usize);
        let mut places = BTreeMap::new();
        for parameter in 0..count {
            let head = at + parameter as usize * 12;
            let (kind, stage, body) = (word(part, head)?, word(part, head + 4)?, word(part, head + 8)? as usize);
            match kind {
                0 => {
                    let (ranges, first) = (word(part, body)? as usize, word(part, body + 4)? as usize);
                    let size = if version >= 2 { 24 } else { 20 };
                    let mut next = 0;
                    for r in 0..ranges {
                        let range = first + r * size;
                        let (kind, number, base, space) = (word(part, range)?, word(part, range + 4)?, word(part, range + 8)?, word(part, range + 12)?);
                        let offset = word(part, range + size - 4)?;
                        let start = if offset == APPEND { next } else { offset };
                        next = start.saturating_add(number);
                        let letter = ['t', 'u', 'b', 's'][kind.min(3) as usize];
                        if space == 0 {
                            for i in 0..number.min(1024) {
                                places.insert((stage, letter, base + i), Place::Table { parameter, offset: start + i });
                            }
                        }
                    }
                }
                1 => {
                    let (register, space, number) = (word(part, body)?, word(part, body + 4)?, word(part, body + 8)?);
                    if space == 0 {
                        places.insert((stage, 'b', register), Place::Constants { parameter, count: number });
                    }
                }
                _ => {
                    let (register, space) = (word(part, body)?, word(part, body + 4)?);
                    let letter = [' ', ' ', 'b', 't', 'u'][kind.min(4) as usize];
                    if space == 0 {
                        places.insert((stage, letter, register), Place::Address { parameter });
                    }
                }
            }
        }
        Some(Self { places, parameters: count })
    }

    /// Where a stage finds a register: in what is meant for it alone, or for all.
    pub fn place(&self, stage: u32, letter: char, register: u32) -> Option<Place> {
        self.places.get(&(stage, letter, register)).or_else(|| self.places.get(&(0, letter, register))).copied()
    }
}

/// The kinds of parts a pipeline description made of parts (`D3D12_PIPELINE_STATE_STREAM_DESC`) can have.
pub mod part {
    pub const ROOT_SIGNATURE: u32 = 0;
    pub const VERTEX: u32 = 1;
    pub const PIXEL: u32 = 2;
    pub const COMPUTE: u32 = 6;
    pub const TARGETS: u32 = 15;
}

/// The parts of a pipeline description: kind and place of the contents. A part of an unknown kind ends the list, because
/// its size isn't known.
pub fn stream(data: &[u8]) -> Vec<(u32, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(kind) = word(data, at) {
        // Contents that hold a pointer start at the next multiple of 8, others right behind the kind.
        let (start, size) = match kind {
            0 => (8, 8),
            1..=6 | 12 | 19 | 24 | 25 => (8, 16),
            7 => (8, 32),
            8 => (4, 328),
            9 | 13 | 14 | 16 | 18 | 20 => (4, 4),
            10 | 27 => (4, 44),
            11 => (4, 52),
            15 => (4, 36),
            17 => (4, 8),
            21 => (4, 56),
            22 => (8, 24),
            _ => break,
        };
        if at + start + size > data.len() {
            break;
        }
        out.push((kind, at + start));
        at += (start + size).next_multiple_of(8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = b"DXBC".to_vec();
        out.extend([0; 24]);
        out.extend(1u32.to_le_bytes());
        out.extend(36u32.to_le_bytes());
        out.extend(kind);
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    fn words(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn names() {
        let path = b"..\\..\\Dist\\GR\\WIN_D3D12_Pdb\\PostProcess\\TempAA.ppo.pdb\0\0";
        let mut body = vec![0, 0, path.len() as u8 - 2, 0];
        body.extend(path);
        assert_eq!(name(&container(b"ILDN", &body)).as_deref(), Some("PostProcess\\TempAA.ppo"));
        assert_eq!(name(b"nothing"), None);
    }

    #[test]
    fn registers() {
        let body = words(&[4, 0, 2, 16, 2, 0, 4, 4, 3, 0, 0, 1]);
        let r = Registers::read(&container(b"PSV0", &body)).unwrap();
        assert_eq!(r.0, [('b', 4, 2), ('t', 0, 3), ('t', 1, 3)]);
        assert!(r.has('t', 1) && !r.has('t', 4));
    }

    #[test]
    fn streams() {
        let mut data = words(&[0, 0, 11, 11]);
        data.extend(words(&[2, 0, 1, 1, 2, 2]));
        data.extend(words(&[9, 0xFFFF_FFFF]));
        data.extend(words(&[17, 1, 0, 0]));
        data.extend(words(&[1, 0, 3, 3, 4, 4]));
        assert_eq!(stream(&data), [(0, 8), (2, 24), (9, 44), (17, 52), (1, 72)]);
        assert_eq!(stream(&data[..40]), [(0, 8), (2, 24)]);
    }

    #[test]
    fn root_signatures() {
        // One table for the pixel stage: b0-b3, then t0-t1 right behind; and an address for b5.
        let body = words(&[
            1, 2, 24, 0, 0, 0, // header
            0, 5, 48, 2, 0, 96, // parameters
            2, 56, // table
            2, 4, 0, 0, 0, 0, 2, 0, 0, APPEND, // ranges
            5, 0, // address
        ]);
        let s = RootSignature::read(&container(b"RTS0", &body)).unwrap();
        assert_eq!(s.place(5, 'b', 3), Some(Place::Table { parameter: 0, offset: 3 }));
        assert_eq!(s.place(5, 't', 1), Some(Place::Table { parameter: 0, offset: 5 }));
        assert_eq!(s.place(1, 'b', 5), Some(Place::Address { parameter: 1 }));
        assert_eq!(s.place(1, 'b', 3), None);
    }
}
