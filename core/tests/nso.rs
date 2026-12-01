use oboromi_core::cpu::{cpu_manager::BackendError, nso};
use sha2::{Digest, Sha256};
use std::{io::Write, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_PROCESS: u32 = 0xd400_00e1;

fn set_word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn literal_block(bytes: &[u8]) -> Vec<u8> {
    // The test payloads fit in a literal-only LZ4 block with at most one length byte.
    let mut block = vec![(bytes.len().min(15) as u8) << 4];
    if bytes.len() >= 15 {
        block.push(u8::try_from(bytes.len() - 15).unwrap());
    }
    block.extend_from_slice(bytes);
    block
}

fn image(words: &[u32], compressed: bool) -> Vec<u8> {
    let text: Vec<u8> = words.iter().copied().flat_map(u32::to_le_bytes).collect();
    let mut image = vec![0; 0x100];
    image[..4].copy_from_slice(b"NSO0");
    set_word(&mut image, 0x0c, if compressed { 0x3f } else { 0x38 });
    set_word(&mut image, 0x3c, 0x1000);

    for (index, bytes) in [text.as_slice(), b"NSO\n", &[42; 8]]
        .into_iter()
        .enumerate()
    {
        let desc = 0x10 + index * 0x10;
        let data = if compressed {
            literal_block(bytes)
        } else {
            bytes.to_vec()
        };
        let file_offset = u32::try_from(image.len()).unwrap();
        set_word(&mut image, desc, file_offset);
        set_word(&mut image, desc + 4, u32::try_from(index * 0x1000).unwrap());
        set_word(&mut image, desc + 8, u32::try_from(bytes.len()).unwrap());
        set_word(
            &mut image,
            0x60 + index * 4,
            u32::try_from(data.len()).unwrap(),
        );
        let hash_offset = 0xa0 + index * 32;
        image[hash_offset..hash_offset + 32].copy_from_slice(&Sha256::digest(bytes));
        image.extend_from_slice(&data);
    }
    image
}

fn run(bytes: &[u8]) -> Result<Vec<String>, BackendError> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    let mut lines = Vec::new();
    nso::run(file, TIMEOUT, |line| lines.push(line.to_owned()))?;
    Ok(lines)
}

#[test]
fn standalone_nso_reaches_exit_with_zeroed_writable_bss() -> Result<(), BackendError> {
    let words = [
        // Check and write the BSS on the page after the file-backed data.
        0xf000_0002,
        0xf940_0043,
        0xb500_00e3,
        0xd280_00e3,
        0xf900_0043,
        // Write the string in .rodata through the debug SVC and exit.
        0xb000_0000,
        0xd280_0081,
        0xd400_04e1,
        EXIT_PROCESS,
        0xd420_0020,
    ];
    for compressed in [false, true] {
        assert_eq!(
            run(&image(&words, compressed))?,
            [
                "A64 entry at 0x10000000",
                "Guest: NSO",
                "Guest exited via svcExitProcess."
            ],
        );
    }
    Ok(())
}

#[test]
fn nso_rejects_bad_segments_and_unsupported_compression() {
    let mut bytes = image(&[EXIT_PROCESS], true);
    bytes.pop();
    assert!(
        run(&bytes)
            .unwrap_err()
            .to_string()
            .contains(".data file range")
    );

    let mut bytes = image(&[EXIT_PROCESS], false);
    set_word(&mut bytes, 0x24, 0);
    assert!(
        run(&bytes)
            .unwrap_err()
            .to_string()
            .contains(".rodata memory range")
    );

    let mut bytes = image(&[EXIT_PROCESS], true);
    bytes[0xa0] ^= 1;
    assert!(
        run(&bytes)
            .unwrap_err()
            .to_string()
            .contains(".text SHA-256 mismatch")
    );

    let mut bytes = image(&[EXIT_PROCESS], true);
    bytes[0x0c] |= 0x80;
    assert!(
        run(&bytes)
            .unwrap_err()
            .to_string()
            .contains("ZBIC compression")
    );
}

#[test]
fn nso_execute_only_text_cannot_be_read_as_data() {
    let mut bytes = image(&[0x1000_0000, 0xb940_0001, EXIT_PROCESS], false);
    bytes[0x0c] |= 0x40;
    assert!(run(&bytes).unwrap_err().to_string().contains("DataAbort"));
}

#[test]
fn nso_reports_an_unhandled_call_as_a_failure() {
    let bytes = image(&[0xd400_0aa1, EXIT_PROCESS], false);
    assert!(
        run(&bytes)
            .unwrap_err()
            .to_string()
            .contains("unhandled SVC #0x55")
    );
}
