//! Present the package tree as the byte-addressable RomFS expected by IStorage.
use super::{Extent, NONE, Node, Result};
use crate::cpu::exefs::Storage;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

const DATA: u64 = 0x200;

#[derive(Default)]
struct Table {
    records: Vec<u8>,
    entries: Vec<(u32, u32)>,
}

impl Table {
    fn link(&mut self, field: u32, target: u32) {
        let start = field as usize;
        self.records[start..start + 4].copy_from_slice(&target.to_le_bytes());
    }

    fn add(&mut self, parent: u32, name: &str, data: Option<(u64, u64)>) -> u32 {
        let offset = self.records.len() as u32;
        self.records.extend(parent.to_le_bytes());
        self.records.extend(NONE.to_le_bytes());
        if let Some((at, size)) = data {
            self.records.extend(at.to_le_bytes());
            self.records.extend(size.to_le_bytes());
        } else {
            self.records.extend([0xff; 8]);
        }
        let hash = name.bytes().fold(parent ^ 123456789, |hash, byte| {
            hash.rotate_right(5) ^ u32::from(byte)
        });
        self.entries.push((hash, offset));
        self.records.extend(NONE.to_le_bytes());
        self.records.extend((name.len() as u32).to_le_bytes());
        self.records.extend(name.as_bytes());
        self.records
            .resize(self.records.len().next_multiple_of(4), 0);
        offset
    }

    fn finish(mut self, chain: u32) -> [Vec<u8>; 2] {
        let count = self.entries.len().max(3) | 1;
        let mut buckets = vec![NONE; count];
        for (hash, offset) in std::mem::take(&mut self.entries) {
            let previous = std::mem::replace(&mut buckets[hash as usize % count], offset);
            self.link(offset + chain, previous);
        }
        [
            buckets.into_iter().flat_map(u32::to_le_bytes).collect(),
            self.records,
        ]
    }
}

#[derive(Default)]
struct Layout {
    dirs: Table,
    files: Table,
    spans: Vec<(u64, Extent)>,
    size: u64,
}

impl Layout {
    fn directory(&mut self, nodes: &[Node], id: usize, parent: u32, depth: u32) -> Result<u32> {
        if depth > 128 {
            return Err("NUP directory nesting too deep".into());
        }
        let node = &nodes[id];
        let dir = self
            .dirs
            .add(parent, if depth == 0 { "" } else { &node.name }, None);
        let mut previous = None;
        for child in node.children.iter().map(|&i| &nodes[i]) {
            let Some(extent) = &child.extent else {
                continue;
            };
            self.size = self.size.next_multiple_of(16);
            let file = self
                .files
                .add(dir, &child.name, Some((self.size, extent.size)));
            if let Some(last) = previous {
                self.files.link(last + 4, file);
            } else {
                self.dirs.link(dir + 12, file);
            }
            previous = Some(file);
            if extent.size != 0 {
                self.spans.push((DATA + self.size, extent.clone()));
            }
            self.size += extent.size;
        }
        let mut link = dir + 8;
        for &child in &node.children {
            if nodes[child].extent.is_none() {
                let sub = self.directory(nodes, child, dir, depth + 1)?;
                self.dirs.link(link, sub);
                link = sub + 4;
            }
        }
        Ok(dir)
    }
}

struct RomFs {
    source: File,
    header: Vec<u8>,
    spans: Vec<(u64, Extent)>,
    table_start: u64,
    tables: Vec<u8>,
    cached: Option<(usize, File)>,
}

pub(super) fn mount(source: File, nodes: &[Node], root: usize) -> Result<Box<dyn Storage>> {
    let mut layout = Layout::default();
    layout.directory(nodes, root, 0, 0)?;
    let table_start = DATA + layout.size.next_multiple_of(4);
    let mut header = 0x50u64.to_le_bytes().to_vec();
    let mut tables = Vec::new();
    for bytes in layout
        .dirs
        .finish(16)
        .into_iter()
        .chain(layout.files.finish(24))
    {
        header.extend((table_start + tables.len() as u64).to_le_bytes());
        header.extend((bytes.len() as u64).to_le_bytes());
        tables.extend(bytes);
    }
    header.extend(DATA.to_le_bytes());
    header.resize(DATA as usize, 0);
    Ok(Box::new(RomFs {
        source,
        header,
        spans: layout.spans,
        table_start,
        tables,
        cached: None,
    }))
}

impl Storage for RomFs {
    fn size(&self) -> u64 {
        self.table_start + self.tables.len() as u64
    }

    fn read_at(&mut self, offset: u64, data: &mut [u8]) -> io::Result<()> {
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|&v| v <= self.size())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        data.fill(0);
        if offset < DATA {
            let header = &self.header[offset as usize..end.min(DATA) as usize];
            data[..header.len()].copy_from_slice(header);
        }
        if end > self.table_start {
            let start = offset.max(self.table_start);
            data[(start - offset) as usize..].copy_from_slice(
                &self.tables
                    [(start - self.table_start) as usize..(end - self.table_start) as usize],
            );
        }
        let first = self
            .spans
            .partition_point(|(start, extent)| start + extent.size <= offset);
        for (index, (start, extent)) in self.spans.iter().enumerate().skip(first) {
            if *start >= end {
                break;
            }
            if self.cached.as_ref().is_none_or(|(id, _)| *id != index) {
                let file = extent.unpack(&mut self.source).map_err(io::Error::other)?;
                self.cached = Some((index, file));
            }
            let file = &mut self.cached.as_mut().unwrap().1;
            let from = offset.max(*start);
            let to = end.min(start + extent.size);
            file.seek(SeekFrom::Start(from - start))?;
            file.read_exact(&mut data[(from - offset) as usize..(to - offset) as usize])?;
        }
        Ok(())
    }
}
