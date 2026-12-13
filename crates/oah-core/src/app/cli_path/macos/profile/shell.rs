//! Static subset for an interactive login. Accept complete statements only:
//! comments, literal scalar exports, absolute or HOME-relative PATH lists,
//! zsh path arrays and RCS, simple aliases, inert named helpers, and the
//! return guards below. Only a whole inherited path element retains lookup.
//! Unmatched syntax, calls, sourcing, substitutions and open control flow
//! cannot establish activation. The caller applies effects in file order.

pub(super) enum Entry<'a> {
    Inherited,
    Home(&'a str),
    Absolute(&'a str),
}

pub(super) enum Effect<'a> {
    Inert,
    Alias(Vec<&'a str>),
    Function(&'a str),
    Shadow,
    Return,
    MaybeReturn,
    Rcs(bool),
    Path(Vec<Entry<'a>>),
    Unknown,
}

use Effect::*;

fn tokens(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut input = text;
    while !input.is_empty() {
        input = input.trim_start_matches([' ', '\t']);
        if input.starts_with('#') {
            input = input.trim_start_matches(|c| c != '\n');
        }
        if let Some(rest) = input.strip_prefix('\n') {
            match out.as_slice() {
                [] | [.., ";" | ";;" | "{" | "in" | "then" | "\n"] => {}
                [.., "(", ")"] | [.., "function", _] => out.push("\n"),
                _ => out.push(";"),
            }
            input = rest;
        } else if input.starts_with(";;") || input.starts_with("&&") || input.starts_with("||") {
            out.push(&input[..2]);
            input = &input[2..];
        } else if input.starts_with(['(', ')', ';']) {
            out.push(&input[..1]);
            input = &input[1..];
        } else if !input.is_empty() {
            let mut quote = None;
            let mut escaped = false;
            let mut end = input.len();
            for (i, ch) in input.char_indices() {
                if escaped {
                    escaped = false;
                    continue;
                }
                match (quote, ch) {
                    (None, ' ' | '\t' | '\n' | ';' | '(' | ')') => {
                        end = i;
                        break;
                    }
                    (None, '&' | '|')
                        if input[i..].starts_with("&&") || input[i..].starts_with("||") =>
                    {
                        end = i;
                        break;
                    }
                    (None | Some('"'), '\\') => escaped = true,
                    (None, '\'' | '"') => quote = Some(ch),
                    (Some(q), _) if ch == q => quote = None,
                    _ => {}
                }
            }
            out.push(&input[..end]);
            if quote.is_some() || escaped {
                out.push("");
            }
            input = &input[end..];
        }
    }
    out
}

pub(super) fn effects(text: &str, zsh: bool) -> Vec<Effect<'_>> {
    let words = tokens(text);
    let mut rest = words.as_slice();
    let mut result = Vec::new();
    while !rest.is_empty() {
        let (effect, next) = statement(rest, zsh);
        rest = match next {
            [] => &[],
            [";", tail @ ..] => tail,
            _ => {
                result.push(Unknown);
                next
            }
        };
        result.push(effect);
    }
    result
}

fn statement<'w, 'a>(words: &'w [&'a str], zsh: bool) -> (Effect<'a>, &'w [&'a str]) {
    let header = match words {
        ["function", name, "(", ")", tail @ ..]
        | [name, "(", ")", tail @ ..]
        | ["function", name, tail @ ..] => Some((*name, tail)),
        _ => None,
    };
    if let Some((name, tail)) = header {
        let keyword = words[0] == "function";
        if oah(name) || (keyword && zsh && additional_oah(tail)) {
            return (Shadow, &[]);
        }
        let tail = tail.strip_prefix(&["\n"]).unwrap_or(tail);
        if let ["{", body @ ..] = tail {
            let (safe, rest) = helper(body);
            let effect = if !safe || !benign_name(name) {
                Unknown
            } else if keyword {
                Inert
            } else {
                Function(name)
            };
            return (effect, rest);
        }
        return (Unknown, tail);
    }
    if let ["case", subject, "in", body @ ..] = words {
        let subject = quoted(subject, '"').unwrap_or(subject);
        let branch = match subject {
            "$-" => body
                .strip_prefix(&["*i*", ")", ";;"])
                .map(|rest| (Inert, rest)),
            "$HOME" => Some((Return, body)),
            _ => None,
        };
        if let Some((effect, ["*", ")", "return", ";;", "esac", tail @ ..])) = branch {
            return (effect, tail);
        }
    }
    if let ["if", "[", op, var, "]", tail @ ..] = words
        && let Some(rest) = tail.strip_prefix(&[";", "then", "return", ";", "fi"])
    {
        return (guard(op, var, "&&"), rest);
    }
    if let ["[", op, var, "]", "&&", "{", "return", ";", "}", tail @ ..] = words {
        return (guard(op, var, "&&"), tail);
    }
    let end = words.iter().position(|w| *w == ";").unwrap_or(words.len());
    (simple(&words[..end], zsh), &words[end..])
}

fn helper<'w, 'a>(words: &'w [&'a str]) -> (bool, &'w [&'a str]) {
    let mut depth = 1;
    let mut valid = true;
    let mut start = true;
    for (i, &word) in words.iter().enumerate() {
        match word {
            "{" => {
                valid &= start;
                depth += 1;
            }
            "}" => {
                valid &= i > 0 && words[i - 1] == ";";
                depth -= 1;
                if depth == 0 {
                    return (valid, &words[i + 1..]);
                }
                start = false;
            }
            ";" | "&&" | "||" => {
                valid &= !start;
                start = true;
            }
            _ => {
                valid &= i == 0 || words[i - 1] != "}";
                valid &= !start || !reserved(word);
                valid &= helper_word(word);
                start = false;
            }
        }
    }
    (false, &[])
}

fn oah(name: &str) -> bool {
    matches!(name, "oah" | "'oah'" | "\"oah\"")
}

fn additional_oah(words: &[&str]) -> bool {
    words
        .iter()
        .take_while(|n| identifier(n) && !reserved(n))
        .any(|n| oah(n))
}

fn helper_word(word: &str) -> bool {
    if word == ">&2" || quoted(word, '\'').is_some() {
        return true;
    }
    let value = quoted(word, '"').unwrap_or(word);
    if let Some(param) = value.strip_prefix("${").and_then(|v| v.strip_suffix('}')) {
        let (name, default) = param.split_once(":-").unwrap_or((param, ""));
        return (identifier(name) || name.parse::<u32>().is_ok()) && literal(default);
    }
    !word.is_empty()
        && !word.contains(['(', ')', '{', '}', '<', '>', '`', '|', '&', '\\', ';', '!'])
        && !word.contains("$[")
}

fn reserved(word: &str) -> bool {
    const KEYWORDS: &str = "if then fi else elif case esac in do done for while until select
        function time repeat foreach end coproc ! [[ ]] ;;";
    KEYWORDS.split_ascii_whitespace().any(|w| w == word)
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn benign_name(name: &str) -> bool {
    const SPECIAL: &str = "alias builtin export set setopt unsetopt return typeset command
        exec eval source trap exit unset readonly declare emulate disable enable
        shopt bindkey zstyle hash autoload true false precmd preexec periodic chpwd
        zshaddhistory zsh_directory_name command_not_found_handler command_not_found_handle";
    identifier(name)
        && !reserved(name)
        && !name.starts_with("TRAP")
        && !SPECIAL.split_ascii_whitespace().any(|s| s == name)
}

fn guard(op: &str, var: &str, test: &str) -> Effect<'static> {
    let variable = quoted(var, '"').and_then(|v| v.strip_prefix('$'));
    match (op, variable, test) {
        ("-n", Some("HOME"), "&&") | ("-z", Some("HOME"), "||") => Return,
        ("-n" | "-z", Some("HOME"), _) => Inert,
        ("-n" | "-z", Some(name), _) if identifier(name) => MaybeReturn,
        _ => Unknown,
    }
}

fn simple<'a>(words: &[&'a str], zsh: bool) -> Effect<'a> {
    match words {
        ["return"] | ["return", "0" | "1"] => Return,
        ["[[", "$-" | "\"$-\"", "!=", "*i*", "]]", "&&", "return"] => Inert,
        ["[", op, var, "]", test @ ("||" | "&&"), "return"]
        | ["[", op, var, "]", test @ ("||" | "&&"), "return", "0" | "1"] => guard(op, var, test),
        _ if declares_oah(words, zsh) => Shadow,
        ["alias", args @ ..] | ["builtin", "alias", args @ ..] if !args.is_empty() => args
            .iter()
            .map(|arg| {
                let (name, value) = arg.split_once('=')?;
                let value = quoted(value, '\'')
                    .or_else(|| quoted(value, '"'))
                    .unwrap_or(value);
                (benign_name(name)
                    && value.split(' ').all(literal)
                    && value
                        .split_whitespace()
                        .next()
                        .is_some_and(|cmd| !reserved(cmd)))
                .then_some(name)
            })
            .collect::<Option<_>>()
            .map_or(Unknown, Alias),
        ["setopt" | "unsetopt", options @ ..] if zsh && !options.is_empty() => {
            options_effect(options, words[0] == "setopt")
        }
        ["set", "-o" | "+o", option] if zsh => options_effect(&[option], words[1] == "-o"),
        ["autoload", "-Uz", names @ ..]
            if zsh && !names.is_empty() && names.iter().all(|n| benign_name(n)) =>
        {
            Inert
        }
        ["bindkey", "-e" | "-v"] | ["zstyle", "':completion:*'", "menu", "select"] if zsh => Inert,
        ["fpath=", "(", parts @ .., ")"]
            if zsh
                && parts
                    .iter()
                    .all(|v| *v == "$fpath" || directory(v).is_some()) =>
        {
            Inert
        }
        ["shopt", "-s" | "-u", options @ ..]
            if !zsh
                && !options.is_empty()
                && options.iter().all(|o| {
                    matches!(*o, "histappend" | "checkwinsize" | "cmdhist" | "lithist")
                }) =>
        {
            Inert
        }
        ["typeset", "-U", "path", "PATH"] if zsh => Inert,
        ["path=" | "path+=", "(", parts @ .., ")"] if zsh => {
            let inherit = (words[0] == "path+=").then_some("$path");
            path(inherit.into_iter().chain(parts.iter().copied()), true)
        }
        [":" | "true" | "false"] | ["export", "PATH"] => Inert,
        ["export", value] | [value] if value.starts_with("PATH=") => {
            let value = &value["PATH=".len()..];
            match quoted(value, '"') {
                Some(list) if list.contains('~') => Unknown,
                list => path(list.unwrap_or(value).split(':'), false),
            }
        }
        ["export", vars @ ..] if !vars.is_empty() && vars.iter().all(|v| setting(v, true, zsh)) => {
            Inert
        }
        vars if !vars.is_empty() && vars.iter().all(|v| setting(v, false, zsh)) => Inert,
        _ => Unknown,
    }
}

fn declares_oah(words: &[&str], zsh: bool) -> bool {
    words
        .split_inclusive(|w| {
            matches!(
                *w,
                "&&" | "||" | "then" | "else" | "do" | "{" | "if" | ")" | ";;"
            )
        })
        .any(|part| {
            let cmd = part
                .strip_prefix(&["builtin"])
                .or_else(|| part.strip_prefix(&["command"]))
                .unwrap_or(part);
            match cmd {
                ["alias" | "hash", args @ ..] => {
                    args.iter().any(|a| {
                        a.split_once('=')
                            .is_some_and(|(n, _)| n.trim_matches(['\'', '"']) == "oah")
                    }) || matches!(cmd, ["hash", "-p", _, "oah", ..])
                }
                ["autoload", args @ ..] if zsh => args.iter().any(|n| oah(n)),
                ["function", name, tail @ ..] => oah(name) || (zsh && additional_oah(tail)),
                [name, "(", ")", ..] => oah(name),
                _ => false,
            }
        })
}

fn options_effect(options: &[&str], positive: bool) -> Effect<'static> {
    let mut effect = Inert;
    for option in options {
        let name = option.replace('_', "").to_ascii_lowercase();
        let (enabled, name) = name
            .strip_prefix("no")
            .map_or((positive, name.as_str()), |n| (!positive, n));
        match name {
            "rcs" => effect = Rcs(enabled),
            "autocd" | "beep" | "appendhistory" | "extendedhistory" | "histignoredups"
            | "histignorealldups" | "histignorespace" | "histfindnodups" | "histsavenodups"
            | "histreduceblanks" | "incappendhistory" | "sharehistory" | "histverify"
            | "autopushd" | "pushdignoredups" | "autolist" | "automenu" => {}
            _ => return Unknown,
        }
    }
    effect
}

fn quoted(value: &str, quote: char) -> Option<&str> {
    value
        .strip_prefix(quote)?
        .strip_suffix(quote)
        .filter(|s| !s.contains(quote))
}

fn path<'a>(parts: impl Iterator<Item = &'a str>, array: bool) -> Effect<'a> {
    parts
        .map(|part| match (array, part) {
            (true, "$path" | "${path[@]}" | "\"${path[@]}\"") | (false, "$PATH" | "${PATH}") => {
                Some(Entry::Inherited)
            }
            _ => directory(part),
        })
        .collect::<Option<_>>()
        .map_or(Unknown, Path)
}

fn directory(value: &str) -> Option<Entry<'_>> {
    let tilde = value.strip_prefix("~/");
    let value = quoted(value, '"').unwrap_or(value);
    if value.starts_with('/') && literal(value) {
        return Some(Entry::Absolute(value));
    }
    let rest = tilde
        .or_else(|| value.strip_prefix("$HOME/"))
        .or_else(|| value.strip_prefix("${HOME}/"))?;
    (!rest.starts_with('/') && literal(rest)).then_some(Entry::Home(rest))
}

fn literal(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_/.-+".contains(&b))
}

fn literal_prompt(value: &str, zsh: bool) -> bool {
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if !zsh => match chars.next() {
                Some(
                    'u' | 'h' | 'H' | 'w' | 'W' | 's' | 'v' | 'V' | 'd' | 't' | 'T' | '@' | 'A'
                    | '#' | 'j' | 'l' | 'n',
                ) => {}
                // Double quotes can leave a bare dollar for prompt expansion.
                Some('$')
                    if chars
                        .peek()
                        .is_none_or(|c| matches!(c, ' ' | '\t' | '\n' | ':' | '>')) => {}
                _ => return false,
            },
            '%' if zsh => match chars.next() {
                Some(
                    '%' | 'n' | 'm' | 'M' | '#' | '~' | '/' | 'd' | '.' | 'c' | 'C' | '*' | 'T'
                    | 't' | '@' | '?' | 'j' | 'l' | 'L' | 'h' | 'B' | 'b' | 'S' | 's' | 'U' | 'u'
                    | 'f' | 'k',
                ) => {}
                Some('D') if chars.peek() != Some(&'{') => {}
                Some('1'..='9')
                    if matches!(chars.next(), Some('~' | '/' | 'd' | '.' | 'c' | 'C' | 'm')) => {}
                _ => return false,
            },
            '`' | '$' | '!' | '\\' => return false,
            c if c.is_control() && !matches!(c, '\t' | '\n') => return false,
            _ => {}
        }
    }
    true
}

fn setting(word: &str, export: bool, zsh: bool) -> bool {
    let (name, raw) = match word.split_once('=') {
        Some(pair) => pair,
        None if export => (word, ""),
        None => return false,
    };
    let single = quoted(raw, '\'');
    let double = quoted(raw, '"');
    let value = single.or(double).unwrap_or(raw);
    match name {
        "HISTSIZE" | "HISTFILESIZE" | "SAVEHIST" => value.bytes().all(|b| b.is_ascii_digit()),
        "PS1" | "PS2" | "PROMPT" | "RPROMPT" | "RPS1" => {
            (single.is_some() || double.is_some()) && literal_prompt(value, zsh)
        }
        _ => {
            const ORDINARY: &str = "HISTFILE HISTCONTROL HISTTIMEFORMAT HISTIGNORE
                BASH_SILENCE_DEPRECATION_WARNING EDITOR VISUAL PAGER LANG LC_ALL LC_CTYPE
                CLICOLOR LSCOLORS DEVICE GOPATH MANPATH PKG_CONFIG_PATH PYTHONPATH NODE_PATH CLASSPATH";
            ORDINARY.split_ascii_whitespace().any(|key| name == key)
                && (single.is_some()
                    || value.split(':').all(|part| {
                        literal(part)
                            || directory(part).is_some()
                            || part.strip_prefix('$') == Some(name)
                    }))
        }
    }
}
