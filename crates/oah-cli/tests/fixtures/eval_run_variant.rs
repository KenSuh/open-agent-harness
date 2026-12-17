use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
    process, thread,
    time::Duration,
};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args == ["--oracle-test"] {
        process::exit(if Path::new("fixed.txt").exists() {
            0
        } else {
            1
        });
    }
    if args == ["--timeout"] {
        println!("started waiting");
        io::stdout().flush().unwrap();
        thread::sleep(Duration::from_secs(30));
        return;
    }
    if args == ["--broken-output"] {
        let output = env::var_os("OAH_EVAL_OUTPUT").unwrap();
        fs::remove_dir(&output).unwrap();
        fs::write(output, b"synthetic artifact collision").unwrap();
        return;
    }
    if args.first().is_some_and(|arg| arg == "--marker") {
        fs::write(&args[1], b"launched").unwrap();
    }
    assert!(env::var_os("OAH_FIXTURE_SECRET").is_none());
    assert!(env::var_os("GIT_CONFIG_COUNT").is_none());
    let mut prompt = String::new();
    io::stdin().read_to_string(&mut prompt).unwrap();
    assert_eq!(prompt, "Replay prompt 한글\r\n");
    let inputs = env::var_os("OAH_EVAL_INPUTS").unwrap();
    assert_eq!(
        fs::read(Path::new(&inputs).join("input.txt")).unwrap(),
        b"synthetic input"
    );
    let requirement = env::var_os("OAH_EVAL_REQUIREMENT").unwrap();
    assert_eq!(fs::read(requirement).unwrap(), b"synthetic requirement");
    if args.iter().any(|arg| arg == "--configured") {
        assert_eq!(
            fs::read(".oah/config.toml").unwrap(),
            b"style = \"short\"\n"
        );
    } else {
        assert!(!Path::new(".oah/config.toml").exists());
    }
    assert!(!Path::new("fixed.txt").exists());
    fs::write("fixed.txt", b"synthetic fix").unwrap();
    let output = env::var_os("OAH_EVAL_OUTPUT").unwrap();
    fs::write(Path::new(&output).join("result.json"),
        br#"{"engine":"fake","findings":[null,{"file":"story.txt","title":"synthetic fixture match"},{"id":9,"files":["story.txt"],"text":"another finding"}],"usage":{"input_tokens":3,"cost_usd":0.125},"rounds":2,"corrections":false}"#
    ).unwrap();
    println!("synthetic stdout 한글");
    eprintln!("synthetic stderr");
}
