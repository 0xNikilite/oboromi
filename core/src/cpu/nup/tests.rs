use super::*;

// A root, an ExeFS directory and two payloads, one raw and one compressed.
fn fixture() -> Result<Vec<u8>> {
    let names = b"exefsmainmain.npdm";
    let mut toc = vec![0; 48 + 64 + 48 + 160 + 12];
    toc[..4].copy_from_slice(b"TOC\x01");
    toc[4] = 1;
    toc[8] = 2;
    toc[16] = 2;
    let pool = toc.len() as u64;
    toc[24..32].copy_from_slice(&pool.to_le_bytes());
    toc[32] = names.len() as u8;
    toc[48] = 42;
    toc[60] = 1;
    toc[64..68].copy_from_slice(&NONE.to_le_bytes());
    toc[112 + 12] = 1;
    toc[136 + 4] = 5;
    toc[136 + 8] = 1;
    toc[136 + 12] = 2;
    toc[320] = 1;
    toc[324] = 2;
    toc[328] = 3;
    toc.extend(names);
    let blob = (128 + toc.len()).next_multiple_of(16);
    let mut data = vec![0; blob];
    for (i, payload) in [b"NSO0", b"META"].into_iter().enumerate() {
        let start = 160 + i * 80;
        let record = &mut toc[start..start + 80];
        record[0] = [5, 9][i];
        record[4] = [4, 9][i];
        record[8] = 4;
        record[16..24].copy_from_slice(&(data.len() as u64).to_le_bytes());
        let stored = if i == 0 {
            payload.to_vec()
        } else {
            zstd::encode_all(payload.as_slice(), 1)?
        };
        record[24] = stored.len() as u8;
        record[32..64].copy_from_slice(&Sha256::digest(payload));
        record[64] = i as u8;
        data.extend(stored);
        data.resize(data.len().next_multiple_of(16), 0);
    }
    let size = data.len() as u64;
    data[..8].copy_from_slice(b"NUP\x01\x80\x00\x01\x00");
    data[8] = 128;
    data[16..24].copy_from_slice(&(toc.len() as u64).to_le_bytes());
    data[24..56].copy_from_slice(&Sha256::digest(&toc));
    data[56..64].copy_from_slice(&(blob as u64).to_le_bytes());
    data[64..72].copy_from_slice(&size.to_le_bytes());
    data[72] = 1;
    data[128..128 + toc.len()].copy_from_slice(&toc);
    Ok(data)
}

fn open(data: &[u8]) -> Result<Package> {
    let mut file = tempfile::tempfile()?;
    file.write_all(data)?;
    Package::open(file)
}

#[test]
fn raw_and_zstd_files_share_a_read_with_alignment_padding() -> Result<()> {
    let package = open(&fixture()?)?;
    assert_eq!(package.id, 42);
    let mut image = romfs::mount(package.file, &package.nodes, package.exefs)?;
    let mut data = [1; 20];
    image.read_at(0x200, &mut data)?;
    assert_eq!(&data[..4], b"NSO0");
    assert_eq!(&data[4..16], &[0; 12]);
    assert_eq!(&data[16..], b"META");
    assert!(image.read_at(image.size() - 1, &mut data).is_err());
    Ok(())
}

#[test]
fn rejects_bad_hashes_and_out_of_range_children() -> Result<()> {
    let mut data = fixture()?;
    let blob = wide(&data, 56) as usize;
    data[blob] ^= 1;
    let mut package = open(&data)?;
    assert!(
        package.nodes[2]
            .extent
            .as_ref()
            .unwrap()
            .unpack(&mut package.file)
            .is_err()
    );
    data[128 + 324] = 99;
    assert!(open(&data).is_err());
    let len = wide(&data, 16) as usize;
    let hash = Sha256::digest(&data[128..128 + len]);
    data[24..56].copy_from_slice(&hash);
    assert!(open(&data).is_err());
    Ok(())
}
