use crate::gpu::sm86::Decoder;
use crate::gpu::spirv::{execution_mode, execution_model, Emitter};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub message: String,
    pub duration: Duration,
}

// helpers to build sm86 instructions
mod inst {
    // Pu = PT (bits 83:81), Pv = PT (bits 86:84): compiler default when no carry-out is used
    const NO_CARRY: u128 = (7u128 << 81) | (7u128 << 84);

    // iadd rd, ra, imm32 (src_type=4, opcode=0x810)
    pub fn iadd_imm(rd: u32, ra: u32, imm32: u32) -> u128 {
        let mut inst: u128 = 0x810;
        inst |= ((rd as u128) & 0xff) << 16;
        inst |= ((ra as u128) & 0xff) << 24;
        inst |= ((imm32 as u128) & 0xffffffff) << 32;
        inst |= 0xFFu128 << 64; // rc=0xFF to bypass assert
        inst |= NO_CARRY;
        inst
    }

    // iadd rd, ra, rb (src_type=1, opcode=0x210)
    pub fn iadd_reg(rd: u32, ra: u32, rb: u32) -> u128 {
        let mut inst: u128 = 0x210;
        inst |= ((rd as u128) & 0xff) << 16;
        inst |= ((ra as u128) & 0xff) << 24;
        inst |= ((rb as u128) & 0xff) << 32;
        inst |= 0xFFu128 << 64; // rc=0xFF to bypass assert
        inst |= NO_CARRY;
        inst
    }

    // iadd3 rd, ra, rb, rc (register form, key 0x210; rc must be 0xFF)
    pub fn iadd3_reg(rd: u32, ra: u32, rb: u32, rc: u32) -> u128 {
        let mut inst: u128 = 0x210;
        inst |= ((rd as u128) & 0xff) << 16;
        inst |= ((ra as u128) & 0xff) << 24;
        inst |= ((rb as u128) & 0xff) << 32;
        inst |= ((rc as u128) & 0xff) << 64;
        inst |= NO_CARRY;
        inst
    }

    // mov rd, imm32 (immediate form, CLASS "mov__RI", key=0x802)
    pub fn mov_imm(rd: u32, imm32: u32) -> u128 {
        let mut inst: u128 = 0x802;
        inst |= ((rd as u128) & 0xff) << 16;
        inst |= ((imm32 as u128) & 0xffffffff) << 32;
        inst
    }

    pub fn mov_reg(rd: u32, rb: u32) -> u128 {
        let mut inst: u128 = 0x202;
        inst |= ((rd as u128) & 0xff) << 16;
        inst |= ((rb as u128) & 0xff) << 32;
        inst
    }

    // iadd32i rd, ra, imm32 with an explicit predicate write.
    // pu = destination predicate (bits 83:81), cop = comparison (86:84), pp = combine op (89:87)
    pub fn iadd32i_pred(rd: u32, ra: u32, imm32: u32, pu: u32, cop: u32, pp: u32) -> u128 {
        let mut inst: u128 = 0x810;
        inst |= ((rd as u128) & 0xff) << 16;
        inst |= ((ra as u128) & 0xff) << 24;
        inst |= ((imm32 as u128) & 0xffffffff) << 32;
        inst |= 0xFFu128 << 64; // rc=0xFF to bypass assert
        inst |= ((pu as u128) & 0x7) << 81;
        inst |= ((cop as u128) & 0x7) << 84;
        inst |= ((pp as u128) & 0x7) << 87;
        inst
    }

    // kill (opcode=0x95b)
    pub fn kill(pred: u32, invert: bool) -> u128 {
        let mut inst: u128 = 0x95b;
        inst |= ((pred as u128) & 0x7) << 12;
        if invert {
            inst |= 1 << 15;
        }
        inst
    }
}

fn run_spirv_val(module: &[u8]) {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new().expect("spirv-val temp file");
    file.write_all(module).expect("spirv-val temp file");
    let output = match std::process::Command::new("spirv-val")
        .arg("--target-env")
        .arg("vulkan1.2")
        .arg(file.path())
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => panic!("spirv-val failed to run: {}", e),
    };
    if !output.status.success() {
        panic!("spirv-val failed:\n{}", String::from_utf8_lossy(&output.stderr));
    }
}

fn run_translation_test(name: &str, instructions: &[u128]) -> TestResult {
    run_translation_test_with(name, instructions, execution_model::GLCOMPUTE, |d, i| d.translate(i))
}

fn run_translation_test_with(
    name: &str,
    instructions: &[u128],
    exec_model: u32,
    mut translate: impl FnMut(&mut Decoder<'_>, u128),
) -> TestResult {
    let start = Instant::now();
    println!("Running test: {} ({} instructions)", name, instructions.len());
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut emitter = Emitter::new();
        emitter.emit_header();
        emitter.emit_capability(crate::gpu::spirv::capability::SHADER);
        emitter.emit_memory_model(0, 1);

        let mut decoder = Decoder::new(&mut emitter);
        decoder.init();
        let state_var = decoder.state_variable();

        // set up a function so translated instructions have a valid context
        let void_ty = decoder.get_type_void();
        let func_ty = decoder.ir.emit_type_function(void_ty, &[]);
        let func = decoder.ir.emit_function(void_ty, 0, func_ty);
        // SPIR-V 1.4+ requires the entry point interface to list used globals.
        decoder.ir.emit_entry_point(exec_model, func, "main", &[state_var]);
        match exec_model {
            execution_model::GLCOMPUTE => decoder.ir.emit_execution_mode(func, execution_mode::LOCAL_SIZE, &[1, 1, 1]),
            execution_model::FRAGMENT => decoder.ir.emit_execution_mode(func, execution_mode::ORIGIN_UPPER_LEFT, &[]),
            _ => {}
        }
        decoder.ir.emit_label();

        for &inst in instructions {
            translate(&mut decoder, inst);
        }

        // KILL PT already ends the block with OpKill.
        if !decoder.ir.block_terminated() {
            decoder.ir.emit_return();
        }
        decoder.ir.emit_function_end();
        decoder.ir.finalize();
        decoder.ir.validate();
        run_spirv_val(&decoder.ir.to_bytes());
    }));

    let duration = start.elapsed();
    match result {
        Ok(()) => TestResult {
            name: name.to_string(),
            passed: true,
            message: "PASS".to_string(),
            duration,
        },
        Err(e) => {
            let msg = if let Some(s) = e.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = e.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic".to_string()
            };
            TestResult {
                name: name.to_string(),
                passed: false,
                message: format!("FAIL: {}", msg),
                duration,
            }
        }
    }
}

pub fn run_gpu_tests() -> Vec<String> {
    let mut results = Vec::new();
    let start_time = Instant::now();

    results.push("Starting GPU command and SM86 decoder tests...".to_string());
    println!("Starting GPU command and SM86 decoder tests...");

    let tests = vec![
        super::ampere_dma::diagnostic(),
        run_translation_test("IADD Immediate", &[inst::iadd_imm(1, 2, 42)]),
        run_translation_test("IADD Register", &[inst::iadd_reg(1, 2, 3)]),
        run_translation_test("IADD3 Register", &[inst::iadd3_reg(1, 2, 3, 0xFF)]),
        run_translation_test("MOV immediate", &[inst::mov_imm(1, 0xCAFEBABE)]),
        run_translation_test("MOV register", &[inst::mov_reg(1, 2)]),
        // The dispatcher currently routes key 0x810 to iadd3 first, so call iadd32i directly.
        run_translation_test_with("IADD32I Predicate Write", &[inst::iadd32i_pred(1, 2, 5, 0, 2, 0)],
            execution_model::GLCOMPUTE, |d, i| d.iadd32i(i)),
        // OpKill is only valid in the Fragment execution model.
        run_translation_test_with("KILL PT", &[inst::kill(7, false)],
            execution_model::FRAGMENT, |d, i| d.translate(i)),
    ];

    let mut passed = 0;
    for t in &tests {
        let icon = if t.passed { "Y" } else { "N" };
        let line = format!(
            "{} {} - {} ({:?})",
            icon, t.name, t.message, t.duration
        );
        println!("{}", line);
        results.push(line);
        if t.passed {
            passed += 1;
        }
    }

    let failed = tests.len() - passed;
    let total_time = start_time.elapsed();
    let summary = format!(
        "Total: {} ({} passed, {} failed) time {:?}",
        tests.len(),
        passed,
        failed,
        total_time
    );
    println!("{}", summary);
    results.push(summary);

    results
}
