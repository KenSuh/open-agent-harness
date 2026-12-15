use std::env;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

fn main() {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    assert!(args.len() >= 4 && args[0] == "-C");
    let root = PathBuf::from(&args[1]);
    let fixture = env::current_exe().unwrap();
    assert_eq!(
        root.canonicalize().unwrap(),
        fixture.parent().unwrap().canonicalize().unwrap()
    );
    let case = fs::read_to_string(root.join("mode")).unwrap();
    if args[2..] == ["rev-parse", "--show-toplevel"] {
        match case.as_str() {
            "slow_git_first" => thread::sleep(Duration::from_secs(3)),
            "slow_git_split" => thread::sleep(Duration::from_millis(240)),
            _ => {}
        }
        println!("{}", root.display());
    } else {
        assert_eq!(
            args[2..],
            ["rev-parse", "--path-format=absolute", "--git-common-dir"]
        );
        if case == "slow_git_split" {
            fs::write(root.join("git-second-started"), []).unwrap();
            thread::sleep(Duration::from_millis(300));
            fs::write(root.join("git-second-completed"), []).unwrap();
        }
        println!("{}", root.join("git-common").display());
    }
}
