use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mode = match args.as_slice() {
        [flag] if flag == "--version" => {
            println!("OxiginUpdate {}", oxigindb::RELEASE);
            return ExitCode::SUCCESS;
        }
        [flag]
            if matches!(
                flag.as_str(),
                "--check" | "--apply" | "--automatic" | "--verify"
            ) =>
        {
            flag
        }
        _ => {
            println!(
                "OxiginUpdate {}\n  --verify   Verify installed programs against the local signed manifest\n  --check    Check the signed Windows x64 security feed\n  --apply    Apply verified fixes in the package directory\n\nClose programs to finish pending replacements. Set OXIGIN_NO_UPDATES to disable automatic checks.",
                oxigindb::RELEASE
            );
            return if args.is_empty() || args == ["--help"] {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
    };
    match oxigindb::updates::run(mode) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("OxiginUpdate: {e}");
            ExitCode::FAILURE
        }
    }
}
