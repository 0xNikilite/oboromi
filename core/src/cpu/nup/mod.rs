//! NUP v1. Package names never become host paths.
mod romfs;
#[cfg(test)]
mod tests;

use super::{cpu_manager::BackendError, exefs};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    time::Duration,
};

type Result<T> = std::result::Result<T, BackendError>;
const NONE: u32 = u32::MAX;

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn wide(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

fn block(file: &mut File, offset: u64, size: u64, limit: u64) -> Result<Vec<u8>> {
    let file_size = file.metadata()?.len();
    if size > limit || offset > file_size || size > file_size - offset {
        return Err("invalid NUP block size".into());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[derive(Clone)]
struct Extent {
    offset: u64,
    stored: u64,
    size: u64,
    compressed: bool,
    digest: [u8; 32],
}

impl Extent {
    fn unpack(&self, source: &mut File) -> Result<File> {
        source.seek(SeekFrom::Start(self.offset))?;
        let input = source.take(self.stored);
        let mut reader: Box<dyn Read + '_> = if self.compressed {
            let mut decoder = zstd::Decoder::new(input)?;
            decoder.window_log_max(27)?;
            Box::new(decoder)
        } else {
            Box::new(input)
        };
        let mut output = tempfile::tempfile()?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 128 * 1024];
        let mut remaining = self.size;
        loop {
            let len = reader.read(&mut buffer)?;
            if len == 0 {
                break;
            }
            remaining = remaining
                .checked_sub(len as u64)
                .ok_or("oversized NUP payload")?;
            hash.update(&buffer[..len]);
            output.write_all(&buffer[..len])?;
        }
        if remaining != 0 || hash.finalize()[..] != self.digest {
            return Err("NUP payload size or SHA-256 mismatch".into());
        }
        output.rewind()?;
        Ok(output)
    }
}

struct Node {
    name: String,
    children: Vec<usize>,
    extent: Option<Extent>,
}

pub(crate) struct Package {
    file: File,
    nodes: Vec<Node>,
    exefs: usize,
    romfs: Option<usize>,
    pub id: u64,
    pub metadata: std::collections::BTreeMap<u16, Vec<u8>>,
}

fn table<'a>(input: &mut &'a [u8], count: u64, stride: usize) -> Result<&'a [u8]> {
    let len = usize::try_from(count)?
        .checked_mul(stride)
        .ok_or("NUP table overflow")?;
    let (data, tail) = input.split_at_checked(len).ok_or("truncated NUP table")?;
    *input = tail;
    Ok(data)
}

impl Package {
    pub fn open(mut file: File) -> Result<Self> {
        let size = file.metadata()?.len();
        let h = block(&mut file, 0, 128, 128)?;
        let blob = wide(&h, 56);
        let count = word(&h, 72);
        if &h[..8] != b"NUP\x01\x80\x00\x01\x00"
            || wide(&h, 8) != 128
            || wide(&h, 64) != size
            || count == 0
            || word(&h, 76) != 0
            || blob > size
            || !blob.is_multiple_of(16)
            || blob < 128
            || wide(&h, 16) > blob - 128
        {
            return Err("invalid or unsupported NUP header".into());
        }
        let toc = block(&mut file, 128, wide(&h, 16), 64 << 20)?;
        if Sha256::digest(&toc)[..] != h[24..56]
            || toc.len() < 48
            || &toc[..4] != b"TOC\x01"
            || word(&toc, 4) != count
        {
            return Err("invalid NUP table of contents".into());
        }
        let mut input = &toc[48..];
        let packages = table(&mut input, count.into(), 64)?;
        let mut base = None;
        let mut update = None;
        let mut regions = Vec::new();
        for p in packages.chunks_exact(64) {
            let offset = wide(p, 32);
            let len = u64::from(word(p, 40));
            if len != 0 {
                if offset < blob || offset > size || len > size - offset {
                    return Err("invalid NUP metadata".into());
                }
                regions.push((offset, offset + len, None));
            }
            match p[24] {
                0 if base.is_none() => base = Some(p),
                0 => return Err("multiple NUP base programs".into()),
                1 if update.is_none_or(|prev| word(p, 20) > word(prev, 20)) => update = Some(p),
                1..=4 => (),
                _ => return Err("unknown NUP package type".into()),
            }
        }
        let base = base.ok_or("NUP requires a base game")?;
        let id = wide(base, 0);
        let selected = update.unwrap_or(base);
        if wide(selected, 0) != id || selected[25] != 0 {
            return Err("NUP update requires a matching base game".into());
        }
        let nodes = read_tree(&toc, input, blob, size, regions)?;
        let dir_count = wide(&toc, 8) as usize;
        let root = word(selected, 8) as usize;
        let exefs = word(selected, 12) as usize;
        let romfs = (word(selected, 16) != NONE).then_some(word(selected, 16) as usize);
        if root >= dir_count
            || nodes[..dir_count]
                .iter()
                .any(|dir| dir.children.contains(&root))
            || exefs >= dir_count
            || !nodes[root].children.contains(&exefs)
            || romfs
                .is_some_and(|r| r == exefs || r >= dir_count || !nodes[root].children.contains(&r))
            || !["main", "main.npdm"].iter().all(|name| {
                nodes[exefs]
                    .children
                    .iter()
                    .any(|&i| i >= dir_count && nodes[i].name == *name)
            })
        {
            return Err("missing or invalid NUP program directories".into());
        }
        let mut metadata = std::collections::BTreeMap::new();
        for p in [Some(base), update].into_iter().flatten() {
            let data = block(&mut file, wide(p, 32), word(p, 40).into(), 16 << 20)?;
            let mut rest = data.as_slice();
            while !rest.is_empty() {
                let header = table(&mut rest, 1, 8)?;
                let tag = u16::from_le_bytes([header[0], header[1]]);
                let value = table(&mut rest, word(header, 4).into(), 1)?;
                if (2..=6).contains(&tag)
                    && !value.is_empty()
                    && value.len() <= if tag <= 3 { 4 << 20 } else { 1024 }
                {
                    metadata.insert(tag, value.to_vec());
                }
            }
        }
        Ok(Self {
            file,
            nodes,
            exefs,
            romfs,
            id,
            metadata,
        })
    }

    pub fn run(mut self, timeout: Duration, line: impl Fn(&str)) -> Result<()> {
        line(&format!("NUP program {:016X}", self.id));
        let modules = self.nodes[self.exefs]
            .children
            .iter()
            .filter(|&&i| exefs::MODULE_NAMES.contains(&self.nodes[i].name.as_str()))
            .count();
        line(&format!("Loading {modules} modules"));
        let storage = self
            .romfs
            .map(|root| romfs::mount(self.file.try_clone()?, &self.nodes, root))
            .transpose()?;
        let open = |name: &str| {
            let entry = self.nodes[self.exefs]
                .children
                .iter()
                .map(|&i| &self.nodes[i])
                .find(|n| n.name == name);
            let Some(extent) = entry.and_then(|n| n.extent.as_ref()) else {
                return Ok(None);
            };
            if extent.size > 512 << 20 {
                return Err("NUP module too large".into());
            }
            let file = extent.unpack(&mut self.file)?;
            if name != "main.npdm" {
                line(&format!("Loaded {name}"));
            }
            Ok(Some(file))
        };
        exefs::run_program(open, storage, timeout, &line)
    }
}

// Shared payloads can occupy the same range only when the file records agree.
type Region = (u64, u64, Option<([u8; 32], u64, u8)>);

fn read_tree(
    toc: &[u8],
    mut input: &[u8],
    blob: u64,
    size: u64,
    mut regions: Vec<Region>,
) -> Result<Vec<Node>> {
    let dirs = table(&mut input, wide(toc, 8), 24)?;
    let files = table(&mut input, wide(toc, 16), 80)?;
    let dir_count = dirs.len() / 24;
    let total = dir_count + files.len() / 80;
    let pool = usize::try_from(wide(toc, 24))?;
    let child_bytes = pool
        .checked_sub(toc.len() - input.len())
        .ok_or("invalid NUP string pool")?;
    if total > 500_000 || !child_bytes.is_multiple_of(4) || child_bytes / 4 > total {
        return Err("invalid NUP node count".into());
    }
    let children = table(&mut input, (child_bytes / 4) as u64, 4)?;
    let names = table(&mut input, wide(toc, 32), 1)?;
    let mut nodes = Vec::with_capacity(total);
    let mut seen = vec![false; total];
    let mut name_budget = 64usize << 20;
    for (i, record) in dirs
        .chunks_exact(24)
        .chain(files.chunks_exact(80))
        .enumerate()
    {
        let start = word(record, 0) as usize;
        let len = word(record, 4) as usize;
        name_budget = name_budget.checked_sub(len).ok_or("NUP names too large")?;
        let name = std::str::from_utf8(names.get(start..start + len).ok_or("invalid NUP name")?)?;
        if len > 255 || name.contains(['/', '\\', '\0']) || matches!(name, "." | "..") {
            return Err("invalid NUP name".into());
        }
        let mut node = Node {
            name: name.into(),
            children: vec![],
            extent: None,
        };
        if i < dir_count {
            let first = word(record, 8) as usize;
            let end = first + word(record, 12) as usize;
            for child in children
                .get(first * 4..end * 4)
                .ok_or("invalid NUP child range")?
                .chunks_exact(4)
            {
                let index = word(child, 0) as usize;
                if index >= total || seen[index] {
                    return Err("invalid NUP child".into());
                }
                seen[index] = true;
                node.children.push(index);
            }
        } else {
            let offset = wide(record, 16);
            let stored = wide(record, 24);
            let len = wide(record, 8);
            if record[64] > 1
                || record[65] != 0
                || (record[64] == 0 && stored != len)
                || offset > size
                || stored > size - offset
                || len > 64 << 30
            {
                return Err("invalid NUP extent".into());
            }
            let digest = record[32..64].try_into().unwrap();
            if stored != 0 {
                if offset < blob || !offset.is_multiple_of(16) {
                    return Err("invalid NUP blob offset".into());
                }
                regions.push((offset, offset + stored, Some((digest, len, record[64]))));
            }
            node.extent = Some(Extent {
                offset,
                stored,
                size: len,
                compressed: record[64] == 1,
                digest,
            });
        }
        nodes.push(node);
    }
    regions.sort_unstable();
    for pair in regions.windows(2) {
        if pair[0].1 > pair[1].0 && (pair[0] != pair[1] || pair[0].2.is_none()) {
            return Err("overlapping NUP regions".into());
        }
    }
    for dir in &nodes[..dir_count] {
        let mut unique = HashSet::new();
        for &child in &dir.children {
            let name = &nodes[child].name;
            if name.is_empty() || !unique.insert(name) {
                return Err("invalid NUP directory".into());
            }
        }
    }
    Ok(nodes)
}
