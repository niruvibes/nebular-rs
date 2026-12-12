use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const VARIANTS: [(&str, &str, Option<&str>); 2] = [
    ("nebular_fw_flash", "EMBEDDED_FW_FLASH", None),
    (
        "nebular_fw_ram_safe",
        "EMBEDDED_FW_RAM_SAFE",
        Some("-DRAM_ONLY_SAFE=1"),
    ),
];
const SOURCES: &[&str] = &[
    "startup_tlsr8359.S",
    "board.c",
    "protocol.c",
    "panel.c",
    "flash_store.c",
    "main.c",
];
const COMPILER_NAMES: [&str; 2] = ["tc32-elf-gcc.exe", "tc32-elf-gcc"];

fn main() {
    println!("cargo:rerun-if-changed=firmware/");
    println!("cargo:rerun-if-env-changed=NEBULAR_TC32_BIN");
    println!("cargo:rerun-if-env-changed=NEBULAR_SKIP_FW_BUILD");
    let skip = env::var("NEBULAR_SKIP_FW_BUILD").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    });
    let compiler_override = env::var_os("NEBULAR_TC32_BIN").filter(|path| !path.is_empty());
    if !skip && compiler_override.is_none() {
        println!("cargo:rerun-if-env-changed=PATH");
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let firmware = root.join("firmware");
    let has_source = firmware.join("src/main.c").is_file();
    let compiler = if skip {
        None
    } else if let Some(path) = compiler_override.as_deref() {
        let path = root.join(path);
        let compiler = find_compiler_in(&path).unwrap_or_else(|| {
            panic!(
                "NEBULAR_TC32_BIN points to {}, which does not resolve to a working tc32-elf-gcc executable",
                path.display()
            )
        });
        has_source.then_some(compiler)
    } else if has_source {
        env::var_os("PATH").and_then(|path| {
            env::split_paths(&path).find_map(|directory| find_compiler_in(&root.join(directory)))
        })
    } else {
        None
    };

    let mut generated = String::new();
    let mut available = true;
    for (name, constant, variant) in VARIANTS {
        let filename = format!("{name}.bin");
        let target = out.join(&filename);
        let found = if let Some(compiler) = &compiler {
            compile(compiler, &firmware, &out, name, variant);
            true
        } else {
            let fallback = firmware.join("build").join(&filename);
            if fallback.is_file() {
                println!("cargo:warning=Using prebuilt firmware/build/{filename}");
                validate_binary(&fallback);
                fs::copy(fallback, &target).expect("copy prebuilt TC32 firmware");
                true
            } else {
                false
            }
        };
        available &= found;
        if found {
            generated.push_str(&format!(
                "pub const {constant}: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{filename}\"));\n"
            ));
        } else {
            println!("cargo:warning=Embedding an empty firmware slice for {filename}");
            generated.push_str(&format!("pub const {constant}: &[u8] = &[];\n"));
        }
    }
    generated.push_str(&format!(
        "pub const EMBEDDED_FW_AVAILABLE: bool = {available};\n"
    ));
    fs::write(out.join("embedded.rs"), generated).expect("write embedded firmware bindings");
}

fn find_compiler_in(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        let name = path.file_name()?;
        return (COMPILER_NAMES
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
            && is_tc32_compiler(path))
        .then(|| path.to_path_buf());
    }
    COMPILER_NAMES
        .iter()
        .map(|name| path.join(name))
        .find(|compiler| is_tc32_compiler(compiler))
}

fn is_tc32_compiler(path: &Path) -> bool {
    path.is_file()
        && Command::new(path)
            .arg("-dumpmachine")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).trim() == "tc32-elf"
            })
}

fn compile(compiler: &Path, firmware: &Path, out: &Path, name: &str, variant: Option<&str>) {
    let bin_dir = compiler.parent().expect("compiler parent");
    let path = env::var_os("PATH").unwrap_or_default();
    let path =
        env::join_paths(std::iter::once(bin_dir.to_path_buf()).chain(env::split_paths(&path)))
            .expect("TC32 PATH");
    let suffix = if compiler
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        ".exe"
    } else {
        ""
    };
    let elf = out.join(format!("{name}.elf"));
    let binary = out.join(format!("{name}.bin"));
    let map = out.join(format!("{name}.map"));

    let mut gcc = Command::new(compiler);
    gcc.current_dir(firmware).env("PATH", &path);
    gcc.args([
        "-Os",
        "-std=gnu99",
        "-ffunction-sections",
        "-fdata-sections",
        "-fno-builtin",
        "-fno-common",
        "-fno-jump-tables",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-I",
        "include",
        "-nostartfiles",
        "-nostdlib",
        "-Wl,--gc-sections",
        "-T",
        "tlsr8359.link",
    ])
    .args(variant)
    .args(SOURCES.iter().map(|name| Path::new("src").join(name)));
    gcc.arg(format!("-Wl,-Map,{}", map.display()))
        .arg("-o")
        .arg(&elf);
    checked(&mut gcc);
    checked(
        Command::new(bin_dir.join(format!("tc32-elf-objcopy{suffix}")))
            .env("PATH", &path)
            .args(["-O", "binary"])
            .arg(&elf)
            .arg(&binary),
    );
    let symbols = checked(
        Command::new(bin_dir.join(format!("tc32-elf-nm{suffix}")))
            .env("PATH", &path)
            .arg("-n")
            .arg(&elf),
    );
    let symbols = String::from_utf8_lossy(&symbols.stdout);
    let bss_end = symbol(&symbols, "_end_bss_");
    assert!(
        bss_end <= 0x844000,
        "{name}: _end_bss_ at {bss_end:#x} overlaps the framebuffer"
    );
    let blocks = symbol(&symbols, "_ramcode_size_div_16_");
    let expected_blocks = validate_binary(&binary);
    assert!(
        blocks == expected_blocks,
        "{name}: _ramcode_size_div_16_ is {blocks}, expected {expected_blocks}"
    );
}

fn checked(command: &mut Command) -> std::process::Output {
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn symbol(symbols: &str, name: &str) -> u32 {
    symbols
        .lines()
        .find_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            if let [value, _, symbol] = fields.as_slice()
                && *symbol == name
            {
                return u32::from_str_radix(value, 16).ok();
            }
            None
        })
        .unwrap_or_else(|| panic!("missing TC32 symbol {name}"))
}

fn validate_binary(path: &Path) -> u32 {
    let bytes = fs::read(path).expect("read TC32 binary");
    assert!(
        (32..=12288).contains(&bytes.len()) && bytes.get(8..12) == Some(b"KNLT"),
        "{} must have KNLT at offset 8 and be 32..12288 bytes",
        path.display()
    );
    let expected_blocks = bytes.len().div_ceil(256) as u32 * 16;
    let load = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    let size = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    assert!(
        load == 0x00880000 + expected_blocks && size as usize == bytes.len(),
        "{}: boot header does not cover the entire binary",
        path.display()
    );
    expected_blocks
}
