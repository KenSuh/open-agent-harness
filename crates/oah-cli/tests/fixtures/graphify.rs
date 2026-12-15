use std::io::{self, Write};

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let cwd = std::env::current_dir()?;
    write!(out, "{}\0", cwd.display())?;
    for arg in &args {
        write!(out, "{arg}\0")?;
    }
    out.write_all(b"\noutput: \xe2\x98\x83 \xff\r\n")?;
    err.write_all(b"diagnostic: \xeb\x85\xb8\xeb\x93\x9c \xff\n")?;
    out.flush()?;
    err.flush()?;
    if args.iter().any(|arg| arg == "timeout") {
        std::thread::sleep(std::time::Duration::from_secs(6));
    }
    if args.iter().any(|arg| arg == "error") {
        std::process::exit(17);
    }
    #[cfg(windows)]
    if args.iter().any(|arg| arg == "large-exit") {
        std::process::exit(301);
    }
    Ok(())
}
