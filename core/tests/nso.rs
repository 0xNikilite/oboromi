use oboromi_core::cpu::{cpu_manager::BackendError, exefs, nso};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path, time::Duration};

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

fn write_npdm(directory: &Path, flags: u8) -> std::io::Result<()> {
    let mut meta = [0; 0x80];
    meta[..4].copy_from_slice(b"META");
    meta[0xc] = flags;
    set_word(&mut meta, 0x1c, 0x4000);
    fs::write(directory.join("main.npdm"), meta)
}

fn run_exefs(directory: &Path) -> Result<Vec<String>, BackendError> {
    let mut lines = Vec::new();
    exefs::run(directory, TIMEOUT, |line| lines.push(line.to_owned()))?;
    Ok(lines)
}

#[test]
fn exefs_bootstraps_rtld_and_calls_across_modules() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let rtld = [
        // Check the launch argument and query the initial thread handle.
        0xb500_0260, 0xaa01_03e9, 0xd400_04a1, 0x3500_0200, 0xb400_01e1,
        // Query main's address and memory type using the guest stack as output.
        0xd100_c3ff, 0x9100_03e0, 0x9000_0022, 0xd400_00c1, 0x3500_0140,
        0xf940_03e8, 0xeb02_011f, 0x5400_00e1, 0xb940_13e8, 0x7100_0d1f, 0x5400_0081,
        // Restore the arguments and stack, then jump to main.
        0xaa09_03e1, 0x9100_c3ff, 0xd61f_0040, 0xd420_0020,
    ];
    #[rustfmt::skip]
    let main = [
        // Ask GetInfo for the 42-bit address space selected by main.npdm.
        0xb400_0261, 0x5280_01a1, 0x5290_0022, 0x72bf_ffe2, 0xd280_0003,
        0xd400_0521, 0x3500_01a0, 0xd2c0_8003, 0xeb03_003f, 0x5400_0141,
        // Call into sdk past subsdk2, check its result, print and exit.
        0x9000_0042, 0xd63f_0040, 0xf100_a81f, 0x5400_00c1, 0xb000_0000, 0xd280_0081,
        0xd400_04e1, 0x3500_0040, EXIT_PROCESS, 0xd420_0040,
    ];

    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 9)?;
    fs::write(directory.path().join("rtld"), image(&rtld, true))?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    fs::write(
        directory.path().join("subsdk2"),
        image(&[0xd420_0060], false),
    )?;
    fs::write(
        directory.path().join("sdk"),
        image(&[0xd280_0540, 0xd65f_03c0], true),
    )?;
    assert_eq!(
        run_exefs(directory.path())?,
        [
            "Mapped rtld at 0x10000000",
            "Mapped main at 0x10004000",
            "Mapped subsdk2 at 0x10008000",
            "Mapped sdk at 0x1000c000",
            "A64 entry at 0x10000000",
            "Guest: NSO",
            "Guest exited via svcExitProcess.",
        ],
    );
    Ok(())
}

#[test]
fn exefs_heap_resize_preserves_existing_data_and_updates_query_memory() -> Result<(), BackendError>
{
    #[rustfmt::skip]
    let main = [
        // Allocate 2 MiB and write a marker, then grow to 4 MiB.
        0xd2a0_0401, 0xd400_0021, 0x3500_0340, 0xaa01_03f4, 0x5280_0555, 0xb900_0295,
        0xd2a0_0801, 0xd400_0021, 0x3500_0280, 0xeb14_003f, 0x5400_0241,
        // Verify the stable heap base, the marker, and zero-filled new pages.
        0xb940_0296, 0x7100_aadf, 0x5400_01e1, 0x9148_0297, 0xb940_02f6, 0x3500_0196,
        // Shrink the heap and query the released address. It should be unmapped.
        0xd2a0_0401, 0xd400_0021, 0x3500_0120, 0xd100_c3ff, 0x9100_03e0, 0xaa17_03e2,
        0xd400_00c1, 0x3500_0080, 0xb940_13f6, 0x3500_0056, EXIT_PROCESS, 0xd420_0020,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn exefs_alias_mapping_keeps_existing_pages_and_unmaps_a_subrange() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Get the alias base, map its first page, and write a marker to it.
        0x5280_0041, 0x5290_0022, 0x72bf_ffe2, 0xd280_0003, 0xd400_0521, 0x3500_0380,
        0xaa01_03f4, 0xaa14_03e0, 0xd282_0001, 0xd400_0581, 0x3500_02e0, 0x5280_0555,
        0xb900_0295,
        // Map across the existing page and verify its contents survived.
        0xaa14_03e0, 0xd286_0001, 0xd400_0581, 0x3500_0220, 0xb940_0296, 0x7100_aadf,
        0x5400_01c1,
        // Unmap only the middle page and check its memory type.
        0x9140_0697, 0xaa17_03e0, 0xd282_0001, 0xd400_05a1, 0x3500_0120, 0xd100_c3ff,
        0x9100_03e0, 0xaa17_03e2, 0xd400_00c1, 0x3500_0080, 0xb940_13f6, 0x3500_0056,
        EXIT_PROCESS, 0xd420_0020,
    ];
    let directory = tempfile::tempdir()?;
    let metadata = directory.path().join("main.npdm");
    write_npdm(directory.path(), 7)?;
    let mut bytes = fs::read(&metadata)?;
    set_word(&mut bytes, 0x14, 0x10_0000);
    fs::write(metadata, bytes)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn exefs_remaps_sdk_bss_into_the_stack_region() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Write to BSS, then borrow that page at the base of the stack region.
        0xd2a2_0013, 0x9140_0e73, 0xb261_1ff4, 0xd282_0015, 0x5280_0a36, 0xb900_0276,
        0xaa14_03e0, 0xaa13_03e1, 0xaa15_03e2, 0xd400_0081, 0x3500_0320, 0xb940_0283,
        0x6b16_007f, 0x5400_02c1,
        // The source is reported locked and has no access permissions.
        0xd101_03ff, 0x9100_03e0, 0xaa13_03e2, 0xd400_00c1, 0x3500_0220, 0xb940_17e3,
        0x7100_047f, 0x5400_01c1, 0xb940_1be3, 0x3500_0183,
        // Write through the stack mapping, unmap it, and read the value from BSS.
        0x5280_0e56, 0xb900_0296, 0xaa14_03e0, 0xaa13_03e1, 0xaa15_03e2, 0xd400_00a1,
        0x3500_00a0, 0xb940_0263, 0x6b16_007f, 0x5400_0041, EXIT_PROCESS, 0xd420_0020,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn exefs_thread_stays_suspended_until_start_and_gets_distinct_tls() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Record main TLS, allocate heap as shared memory and child stack, then create a thread.
        0xd53b_d073, 0xd2a0_0401, 0xd400_0021, 0xb500_05e0, 0xaa01_03f4, 0x1000_05c1,
        0xaa14_03e2, 0x9140_0a83, 0xd280_0384, 0xd280_0025, 0xd400_0101, 0xb500_04e0,
        0xaa01_03f5,
        // Wait before StartThread and confirm the child has not executed yet.
        0x5290_0009, 0x7100_0529, 0x54ff_ffe1, 0x88df_fe89, 0x3500_0429,
        // Start the thread, wait for its signal, and verify distinct ThreadLocal storage.
        0xaa15_03e0, 0xd400_0121, 0xb500_03c0, 0x88df_fe89, 0x34ff_ffe9, 0xf940_0696,
        0xeb13_02df, 0x5400_0320, 0xf940_02c9, 0xf101_093f, 0x5400_02c1, 0xf940_0a89,
        0xf100_093f, 0x5400_0261, 0xd100_c3ff, 0x9100_03e0, 0xaa16_03e2, 0xd400_00c1,
        0xb500_01c0, 0xb940_13e9, 0x7100_313f, 0x5400_0161, 0xb940_1be9, 0x7100_0d3f,
        0x5400_0101,
        // A second StartThread must fail, and closing the thread handle must succeed.
        0xaa15_03e0, 0xd400_0121, 0xb400_00a0, 0xaa15_03e0, 0xd400_02c1, 0xb500_0040,
        EXIT_PROCESS, 0xd420_0020,
        // Child thread entry: write to its own TLS, query its thread ID, and signal main.
        0xd100_43ff, 0xf900_03e0, 0xd53b_d069, 0xd280_084a, 0xf900_012a, 0xf940_03e0,
        0xf900_0409, 0xaa00_03f3, 0x128f_ffe1, 0xd400_04a1, 0xb500_00a0, 0xf900_0a61,
        0x5280_002a, 0x889f_fe6a, 0x1400_0000, 0xd420_0040,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn exefs_thread_keeps_its_id_after_close_and_releases_tls_on_exit() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Create the child on core 0, pin it to core 1, start it and close its handle.
        0xd2a0_0401, 0xd400_0021, 0x3500_0460, 0xaa01_03f4, 0x1000_0441, 0xaa14_03e2,
        0x9140_0a83, 0x5280_0384, 0x5280_0005, 0xd400_0101, 0x3500_0360, 0x2a01_03f5,
        0x2a15_03e0, 0x5280_0021, 0xd280_0042, 0xd400_01e1, 0x3500_02a0, 0x2a15_03e0,
        0xd400_0121, 0x3500_0240, 0x2a15_03e0, 0xd400_02c1, 0x3500_01e0,
        // Unblock the child and wait until its TLS address is unmapped.
        0x5280_0028, 0x889f_fe88, 0x9100_1289, 0x88df_fd28, 0x34ff_ffc8, 0xf940_0696,
        0xd101_03ff, 0x9100_03e0, 0xaa16_03e2, 0xd400_00c1, 0x3500_0080, 0xb940_13e8,
        0x35ff_ff68, EXIT_PROCESS, 0xd420_0020,
        // The child checks CURRENT_THREAD after close, publishes its TLS address, and exits.
        0xaa00_03f3, 0x88df_fe68, 0x34ff_ffe8, 0x128f_ffe1, 0xd400_04a1, 0x3500_0120,
        0xf100_083f, 0x5400_00e1, 0xd53b_d069, 0xf900_0669, 0x9100_1269, 0x5280_0028,
        0x889f_fd28, 0xd400_0141, 0xd420_0040,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn exefs_accepts_main_alone_and_rejects_missing_loader_or_32_bit_metadata()
-> Result<(), BackendError> {
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 3)?;
    fs::write(directory.path().join("main"), image(&[EXIT_PROCESS], false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );

    fs::write(directory.path().join("sdk"), image(&[EXIT_PROCESS], false))?;
    assert!(
        run_exefs(directory.path())
            .unwrap_err()
            .to_string()
            .contains("no rtld")
    );

    write_npdm(directory.path(), 6)?;
    assert!(
        run_exefs(directory.path())
            .unwrap_err()
            .to_string()
            .contains("32-bit instruction set")
    );
    Ok(())
}

#[test]
fn exefs_waits_for_a_child_on_the_same_core() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Save both handles on the stack, then poll the paused child.
        0xd100_83ff, 0x2a01_03f3, 0xb900_03f3, 0x9100_03f4, 0x1000_03a1, 0xaa14_03e2,
        0xd104_03e3, 0x5280_0384, 0x5280_0005, 0xd400_0101, 0x3500_02c0, 0xb900_07e1,
        0x9100_13e1, 0x5280_0022, 0xd280_0003, 0xd400_0301, 0x7100_001f, 0x5400_01e0,
        // Start the child and wait on [main, child]. Expect index 1 and the child's write.
        0xb940_07e0, 0xd400_0121, 0x3500_0180, 0x9100_03e1, 0x5280_0042, 0x9280_0003,
        0xd400_0301, 0x3500_00e0, 0x7100_043f, 0x5400_00a1, 0xb940_0be8, 0x7100_a91f,
        0x5400_0041, EXIT_PROCESS, 0xd420_0020,
        // Child: store 42 and exit.
        0x5280_0548, 0xb900_0808, 0xd400_0141, 0xd420_0040,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn exefs_read_only_data_rejects_guest_writes() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Protect the data page, check QueryMemory, then try to write to it.
        0xd100_c3ff, 0xd2a2_0013, 0x9140_0a73, 0xaa13_03e0, 0xd282_0001, 0x5280_0022,
        0xd400_0041, 0x3500_0340, 0x9100_03e0, 0xaa13_03e2, 0xd400_00c1, 0x3500_02c0,
        0xb940_1be8, 0x7100_051f, 0x5400_0261,
        // Lock the permissions, reject a change back to RW and check the lock bit.
        0xaa13_03e0, 0xd282_0001, 0x5280_0202, 0x5280_0203, 0xd400_0061, 0x3500_01a0,
        0xaa13_03e0, 0x5280_0062, 0xd400_0041, 0x3400_0120, 0x9100_03e0, 0xaa13_03e2,
        0xd400_00c1, 0x3500_00a0, 0xb940_17e8, 0x7100_411f, 0x5400_0041, 0xb900_027f,
        0xd420_0020,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    let error = run_exefs(directory.path()).unwrap_err().to_string();
    assert!(
        error.contains("DataAbort") && error.contains("0x10000080"),
        "{error}"
    );
    Ok(())
}

#[test]
fn exefs_child_can_exit_the_process_after_main_returns() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Pass a pointer to the main thread handle to the child, then exit this thread.
        0xd100_43ff, 0xb900_03e1, 0x1000_0181, 0x9100_03e2, 0xd104_03e3, 0x5280_0384,
        0x5280_0005, 0xd400_0101, 0x3500_00a0, 0x2a01_03e0, 0xd400_0121, 0x3500_0040,
        0xd400_0141, 0xd420_0020,
        // Wait for the main thread to exit before calling ExitProcess.
        0xaa00_03e1, 0x5280_0022, 0x9280_0003, 0xd400_0301, 0x35ff_ff60, 0x35ff_ff41,
        EXIT_PROCESS,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}

#[test]
fn transfer_memory_rejects_overlap_and_restores_writes_on_close() -> Result<(), BackendError> {
    #[rustfmt::skip]
    let main = [
        // Lend the data page read-only and keep the handle in W20.
        0xd000_0013, 0xaa13_03e1, 0xd282_0002, 0xd280_0023, 0xd400_02a1, 0x3500_0200, 0x2a01_03f4,
        // A second loan of the same page must fail.
        0xaa13_03e1, 0xd282_0002, 0xd280_0063, 0xd400_02a1, 0x3400_0140,
        // Close the first handle and write through the original mapping.
        0x2a14_03e0, 0xd400_02c1, 0x3500_00e0, 0xd280_0c65,
        0xf900_0265, 0xf940_0266, 0xeb06_00bf, 0x5400_0041, EXIT_PROCESS, 0xd420_0020,
    ];
    let directory = tempfile::tempdir()?;
    write_npdm(directory.path(), 7)?;
    fs::write(directory.path().join("main"), image(&main, false))?;
    assert_eq!(
        run_exefs(directory.path())?.last().unwrap(),
        "Guest exited via svcExitProcess."
    );
    Ok(())
}
