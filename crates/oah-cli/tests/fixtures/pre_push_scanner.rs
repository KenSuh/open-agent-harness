use std::{env, fs::OpenOptions, io::Write, process};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(env::var_os("FIXTURE_LOG").unwrap())
        .unwrap();
    writeln!(log, "{}", args.join("\0")).unwrap();
    println!("fake stdout [redacted]");
    eprintln!("fake stderr [redacted]");
    process::exit(env::var("FIXTURE_EXIT").unwrap().parse().unwrap());
}
