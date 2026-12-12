//! Just enough of the PE32+ format to read a program's imports and exports
//! and to add a section. Every read is bounds-checked: a broken file gives an
//! error, never a panic.

use std::fmt;

#[derive(Debug)]
pub struct PeError(pub String);

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub type Result<T> = std::result::Result<T, PeError>;

fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(PeError(msg.into()))
}

pub const MACHINE_AMD64: u16 = 0x8664;
pub const FILE_DLL: u16 = 0x2000;
pub const OPT_MAGIC_PE32_PLUS: u16 = 0x20B;
pub const DIR_EXPORT: usize = 0;
pub const DIR_IMPORT: usize = 1;
pub const DIR_SECURITY: usize = 4;
pub const DIR_DELAY_IMPORT: usize = 13;
pub const SECTION_HEADER_SIZE: usize = 40;
pub const SCN_INITIALIZED_DATA: u32 = 0x0000_0040;
pub const SCN_MEM_READ: u32 = 0x4000_0000;
pub const SCN_CNT_CODE: u32 = 0x0000_0020;
pub const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
pub const SCN_MEM_WRITE: u32 = 0x8000_0000;

pub fn u16_at(b: &[u8], o: usize) -> Result<u16> {
    b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]])).ok_or_else(|| PeError(format!("truncated at {o:#x}")))
}

pub fn u32_at(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4)
        .map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
        .ok_or_else(|| PeError(format!("truncated at {o:#x}")))
}

pub fn u64_at(b: &[u8], o: usize) -> Result<u64> {
    b.get(o..o + 8)
        .map(|x| u64::from_le_bytes(x.try_into().unwrap()))
        .ok_or_else(|| PeError(format!("truncated at {o:#x}")))
}

fn put_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn align_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub raw_name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub raw_size: u32,
    pub raw_offset: u32,
    pub characteristics: u32,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub dll: String,
    /// Imported names; ordinals as `#n`.
    pub names: Vec<String>,
    pub delayed: bool,
}

/// A parsed PE32+ image (the file's bytes and where its headers are).
pub struct Pe {
    pub data: Vec<u8>,
    pub coff: usize,
    pub opt: usize,
    pub sections: Vec<Section>,
    pub section_table: usize,
}

impl Pe {
    pub fn parse(data: Vec<u8>) -> Result<Pe> {
        if data.get(0..2) != Some(b"MZ") {
            return err("not a PE file (no MZ header)");
        }
        let pe = u32_at(&data, 0x3C)? as usize;
        if data.get(pe..pe + 4) != Some(b"PE\0\0") {
            return err("not a PE file (no PE signature)");
        }
        let coff = pe + 4;
        let machine = u16_at(&data, coff)?;
        if machine != MACHINE_AMD64 {
            return err(format!("machine {machine:#x}: a native app is x86-64 (0x8664)"));
        }
        let opt = coff + 20;
        if u16_at(&data, opt)? != OPT_MAGIC_PE32_PLUS {
            return err("not PE32+ (64-bit)");
        }
        let n = u16_at(&data, coff + 2)? as usize;
        let section_table = opt + u16_at(&data, coff + 16)? as usize;
        let mut sections = Vec::with_capacity(n);
        for i in 0..n {
            let s = section_table + i * SECTION_HEADER_SIZE;
            let raw_name: [u8; 8] =
                data.get(s..s + 8).ok_or_else(|| PeError("truncated section table".into()))?.try_into().unwrap();
            sections.push(Section {
                name: String::from_utf8_lossy(&raw_name).trim_end_matches('\0').to_string(),
                raw_name,
                virtual_size: u32_at(&data, s + 8)?,
                virtual_address: u32_at(&data, s + 12)?,
                raw_size: u32_at(&data, s + 16)?,
                raw_offset: u32_at(&data, s + 20)?,
                characteristics: u32_at(&data, s + 36)?,
            });
        }
        Ok(Pe { data, coff, opt, sections, section_table })
    }

    pub fn characteristics(&self) -> u16 {
        u16_at(&self.data, self.coff + 18).unwrap_or(0)
    }

    pub fn is_dll(&self) -> bool {
        self.characteristics() & FILE_DLL != 0
    }

    pub fn subsystem(&self) -> u16 {
        u16_at(&self.data, self.opt + 68).unwrap_or(0)
    }

    pub fn section_alignment(&self) -> Result<u32> {
        u32_at(&self.data, self.opt + 32)
    }

    pub fn file_alignment(&self) -> Result<u32> {
        u32_at(&self.data, self.opt + 36)
    }

    pub fn size_of_headers(&self) -> Result<u32> {
        u32_at(&self.data, self.opt + 60)
    }

    /// Data directory `i` as (RVA or file offset, size); (0, 0) if absent.
    pub fn dir(&self, i: usize) -> Result<(u32, u32)> {
        let count = u32_at(&self.data, self.opt + 108)? as usize;
        if i >= count {
            return Ok((0, 0));
        }
        let o = self.opt + 112 + i * 8;
        Ok((u32_at(&self.data, o)?, u32_at(&self.data, o + 4)?))
    }

    /// The file offset of an RVA inside a section's raw data.
    pub fn offset_of(&self, rva: u32) -> Result<usize> {
        for s in &self.sections {
            let size = s.virtual_size.max(s.raw_size);
            if rva >= s.virtual_address && rva < s.virtual_address + size {
                let delta = rva - s.virtual_address;
                if delta >= s.raw_size {
                    return err(format!("RVA {rva:#x} is in {}'s uninitialised part", s.name));
                }
                return Ok((s.raw_offset + delta) as usize);
            }
        }
        if (rva as usize) < self.size_of_headers()? as usize {
            return Ok(rva as usize);
        }
        err(format!("RVA {rva:#x} is in no section"))
    }

    pub fn cstr_at_rva(&self, rva: u32) -> Result<String> {
        let o = self.offset_of(rva)?;
        let rest = self.data.get(o..).ok_or_else(|| PeError("string past the end".into()))?;
        let end = rest.iter().position(|&c| c == 0).ok_or_else(|| PeError("unterminated string".into()))?;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    /// Imported names from a thunk array at `rva` (8-byte entries).
    fn thunk_names(&self, rva: u32) -> Result<Vec<String>> {
        let mut names = Vec::new();
        if rva == 0 {
            return Ok(names);
        }
        let mut o = self.offset_of(rva)?;
        loop {
            let t = u64_at(&self.data, o)?;
            if t == 0 {
                return Ok(names);
            }
            if t & (1 << 63) != 0 {
                names.push(format!("#{}", t & 0xFFFF));
            } else {
                names.push(self.cstr_at_rva((t & 0x7FFF_FFFF) as u32 + 2)?);
            }
            o += 8;
            if names.len() > 100_000 {
                return err("import list doesn't end");
            }
        }
    }

    /// Every DLL the image imports from, normal and delay-loaded.
    pub fn imports(&self) -> Result<Vec<Import>> {
        let mut out = Vec::new();
        let (rva, _) = self.dir(DIR_IMPORT)?;
        if rva != 0 {
            let mut o = self.offset_of(rva)?;
            loop {
                let lookup = u32_at(&self.data, o)?;
                let name = u32_at(&self.data, o + 12)?;
                let first = u32_at(&self.data, o + 16)?;
                if lookup == 0 && name == 0 && first == 0 {
                    break;
                }
                out.push(Import {
                    dll: self.cstr_at_rva(name)?,
                    names: self.thunk_names(if lookup != 0 { lookup } else { first })?,
                    delayed: false,
                });
                o += 20;
            }
        }
        let (rva, _) = self.dir(DIR_DELAY_IMPORT)?;
        if rva != 0 {
            let mut o = self.offset_of(rva)?;
            loop {
                let name = u32_at(&self.data, o + 4)?;
                if name == 0 {
                    break;
                }
                out.push(Import {
                    dll: self.cstr_at_rva(name)?,
                    names: self.thunk_names(u32_at(&self.data, o + 16)?)?,
                    delayed: true,
                });
                o += 32;
            }
        }
        Ok(out)
    }

    /// The names the image exports.
    pub fn exports(&self) -> Result<Vec<String>> {
        let (rva, _) = self.dir(DIR_EXPORT)?;
        if rva == 0 {
            return Ok(Vec::new());
        }
        let o = self.offset_of(rva)?;
        let count = u32_at(&self.data, o + 24)? as usize;
        let names = self.offset_of(u32_at(&self.data, o + 32)?)?;
        (0..count).map(|i| self.cstr_at_rva(u32_at(&self.data, names + i * 4)?)).collect()
    }

    pub fn section(&self, name: &[u8; 8]) -> Option<&Section> {
        self.sections.iter().find(|s| &s.raw_name == name)
    }

    /// A section's raw bytes.
    pub fn section_data(&self, s: &Section) -> Result<&[u8]> {
        let (a, b) = (s.raw_offset as usize, s.raw_offset as usize + s.raw_size as usize);
        self.data.get(a..b).ok_or_else(|| PeError(format!("section {} is past the end of the file", s.name)))
    }

    pub fn set_subsystem(&mut self, v: u16) {
        let o = self.opt + 68;
        put_u16(&mut self.data, o, v);
    }

    /// Appends an initialised, read-only section holding `contents`, after
    /// the last section in memory and at the end of the file, and updates the
    /// headers (section count, SizeOfImage, SizeOfInitializedData).
    pub fn add_section(&mut self, name: [u8; 8], contents: &[u8]) -> Result<()> {
        let header_end = self.section_table + (self.sections.len() + 1) * SECTION_HEADER_SIZE;
        let first_raw = self.sections.iter().filter(|s| s.raw_size > 0).map(|s| s.raw_offset as usize).min();
        if header_end > self.size_of_headers()? as usize || first_raw.is_some_and(|r| header_end > r) {
            return err("no room in the headers for another section header (the linker left none)");
        }
        let (sec_align, file_align) = (self.section_alignment()? as u64, self.file_alignment()? as u64);
        if sec_align == 0 || file_align == 0 {
            return err("section or file alignment is 0");
        }
        let va = self
            .sections
            .iter()
            .map(|s| align_up(s.virtual_address as u64 + s.virtual_size.max(s.raw_size) as u64, sec_align))
            .max()
            .unwrap_or(align_up(self.size_of_headers()? as u64, sec_align));
        let raw_offset = align_up(self.data.len() as u64, file_align);
        let raw_size = align_up(contents.len() as u64, file_align);
        if va + contents.len() as u64 > u32::MAX as u64 || raw_offset + raw_size > u32::MAX as u64 {
            return err("the image would be bigger than 4 GiB");
        }

        // The section's bytes, padded to the file alignment.
        self.data.resize(raw_offset as usize, 0);
        self.data.extend_from_slice(contents);
        self.data.resize((raw_offset + raw_size) as usize, 0);

        // Its header.
        let s = self.section_table + self.sections.len() * SECTION_HEADER_SIZE;
        let h = &mut self.data[s..s + SECTION_HEADER_SIZE];
        h.fill(0);
        h[0..8].copy_from_slice(&name);
        put_u32(h, 8, contents.len() as u32);
        put_u32(h, 12, va as u32);
        put_u32(h, 16, raw_size as u32);
        put_u32(h, 20, raw_offset as u32);
        put_u32(h, 36, SCN_INITIALIZED_DATA | SCN_MEM_READ);

        let n = self.sections.len() as u16 + 1;
        let coff = self.coff;
        put_u16(&mut self.data, coff + 2, n);
        let opt = self.opt;
        let image_end = align_up(va + contents.len() as u64, sec_align) as u32;
        put_u32(&mut self.data, opt + 56, image_end);
        let init = u32_at(&self.data, opt + 8)?.saturating_add(raw_size as u32);
        put_u32(&mut self.data, opt + 8, init);

        self.sections.push(Section {
            name: String::from_utf8_lossy(&name).trim_end_matches('\0').to_string(),
            raw_name: name,
            virtual_size: contents.len() as u32,
            virtual_address: va as u32,
            raw_size: raw_size as u32,
            raw_offset: raw_offset as u32,
            characteristics: SCN_INITIALIZED_DATA | SCN_MEM_READ,
        });
        Ok(())
    }

    /// Recomputes the optional header's CheckSum (the image-help algorithm:
    /// 16-bit one's-complement sum of the file with the field taken as 0,
    /// plus the file's length).
    pub fn update_checksum(&mut self) {
        let field = self.opt + 64;
        put_u32(&mut self.data, field, 0);
        let mut sum: u64 = 0;
        let mut i = 0;
        while i < self.data.len() {
            let lo = self.data[i] as u64;
            let hi = self.data.get(i + 1).copied().unwrap_or(0) as u64;
            sum += lo | hi << 8;
            sum = (sum & 0xFFFF) + (sum >> 16);
            i += 2;
        }
        sum = (sum & 0xFFFF) + (sum >> 16);
        let total = (sum as u32).wrapping_add(self.data.len() as u32);
        put_u32(&mut self.data, field, total);
    }
}
