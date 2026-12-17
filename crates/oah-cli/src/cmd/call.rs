use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use oah_core::native_offer::{Offer, Request, Settlement, SettlementRequest, prepare, settle};
use oah_core::paths::Env;
use oah_core::worker_tier::Tier;

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if let [call, action, rest @ ..] = args
        && call == "call"
        && action == "settle"
    {
        return dispatch_settle(rest);
    }
    let (request, json) = route(args)?;
    let env = Env::from_process().ok()?;
    match prepare(&env, &request)? {
        Ok(offer) => {
            report(&request, offer, json);
            Some(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprintln!("{error}");
            Some(ExitCode::from(if error.starts_with("OAH_LEASE_CHANGED:") {
                1
            } else {
                super::ENVIRONMENT
            }))
        }
    }
}

fn dispatch_settle(args: &[OsString]) -> Option<ExitCode> {
    if cfg!(windows) {
        return None;
    }
    let (mut run, mut digest, mut child, mut outcome, mut result, mut canary) =
        (None, None, None, None, None, None);
    let mut json = false;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str()?;
        if flag == "--json" && !json {
            json = true;
            continue;
        }
        let (flag, inline) = flag.split_once('=').map_or((flag, None), |(key, value)| {
            (key, Some(OsString::from(value)))
        });
        let slot = match flag {
            "--run" => &mut run,
            "--offer-digest" => &mut digest,
            "--host-child-id" => &mut child,
            "--outcome" => &mut outcome,
            "--result-file" => &mut result,
            "--canary" => &mut canary,
            _ => return None,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(match inline {
            Some(value) => value,
            None => args
                .next()
                .filter(|value| !value.as_encoded_bytes().starts_with(b"-"))?
                .clone(),
        });
    }
    let outcome = outcome.as_ref()?.to_str()?;
    if !matches!(outcome, "succeeded" | "failed") {
        return None;
    }
    let request = SettlementRequest {
        run: run.as_ref()?.to_str()?,
        offer_digest: digest.as_ref()?.to_str()?,
        child: child.as_ref()?.to_str()?,
        outcome,
        result: Path::new(result.as_ref()?),
        canary: match &canary {
            Some(value) => Some(value.to_str()?),
            None => None,
        },
    };
    let env = Env::from_process().ok()?;
    match settle(&env, &request)? {
        Ok(settled) => {
            report_settlement(request.run, settled, json);
            Some(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprintln!("{error}");
            Some(ExitCode::from(if error.starts_with("OAH_STATE_IO:") {
                super::ENVIRONMENT
            } else {
                super::REFUSED
            }))
        }
    }
}

fn report_settlement(run: &str, settled: Settlement, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "run": run, "existing": settled.existing, "settlement": settled.settlement,
                "receiving": settled.receiving, "offer": settled.offer,
            }))
            .expect("serialize settlement")
        );
        return;
    }
    let canary = settled.settlement["canary"]
        .as_str()
        .expect("recorded canary state");
    let outcome = settled.settlement["outcome"]
        .as_str()
        .expect("recorded outcome");
    let verification = if canary == "absent" {
        " (unverified)"
    } else {
        ""
    };
    let retry = if settled.existing {
        " (already settled; the first receipt is unchanged)"
    } else {
        ""
    };
    println!(
        "OAH_NATIVE_SETTLED run={run} outcome={outcome} delivery=parent-attested canary={canary}{verification} reads=0/0{retry}"
    );
    println!(
        "The host gave oah no signed receipt, so this is cooperative evidence. It is not counted as a review or process success, and it finishes nothing."
    );
}

fn route(args: &[OsString]) -> Option<(Request<'_>, bool)> {
    let [call, engine, rest @ ..] = args else {
        return None;
    };
    if call != "call" || engine != "codex" {
        return None;
    }
    let (mut stage, mut launcher, mut tier, mut task, mut message, mut packet) =
        (None, None, None, None, None, None);
    let mut json = false;
    let mut no_rerank = false;
    let mut args = rest.iter();
    while let Some(flag) = args.next() {
        let flag = flag.to_str()?;
        if flag == "--json" && !json {
            json = true;
            continue;
        }
        if flag == "--no-rerank" && !no_rerank {
            no_rerank = true;
            continue;
        }
        let (flag, inline) = flag
            .split_once('=')
            .map_or((flag, None), |(key, val)| (key, Some(val)));
        let slot = match flag {
            "--stage" => &mut stage,
            "--launcher" => &mut launcher,
            "--tier" => &mut tier,
            "--task" => &mut task,
            "--message" => &mut message,
            "--packet" => &mut packet,
            _ => return None,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(match inline {
            Some(value) => value,
            None => args
                .next()?
                .to_str()
                .filter(|value| !value.starts_with('-'))?,
        });
    }
    if stage? != "review" || launcher? != "native" {
        return None;
    }
    let tier = match tier? {
        "low" => Tier::Low,
        "medium" => Tier::Medium,
        "high" => Tier::High,
        "max" => Tier::Max,
        _ => return None,
    };
    Some((
        Request {
            task: task.unwrap_or("adhoc"),
            tier,
            message: message.unwrap_or_default(),
            packet: packet.filter(|path| !path.is_empty()),
        },
        json,
    ))
}

fn report(request: &Request<'_>, offer: Offer, json: bool) {
    for warning in &offer.warnings {
        eprintln!("{warning}");
    }
    let run = offer.record["run"].as_str().expect("offer run");
    let bytes = &offer.record["message"]["bytes"];
    let digest = offer.record["message"]["sha256"]
        .as_str()
        .expect("message digest");
    let tier = request.tier.as_str();
    let settle = format!(
        "oah call settle --run {run} --offer-digest {digest} --host-child-id <ID> --outcome succeeded|failed --result-file <FILE> [--canary <VALUE>]"
    );
    if json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({
            "status": "offered", "run": run, "tier": tier, "tier_source": "flag", "offer": offer.record,
            "host": {"tool": "native-subagent", "params": {"message": offer.message}},
            "message": offer.record["message"], "settle": settle,
        })).expect("serialize offer"));
    } else {
        println!(
            "OAH_NATIVE_OFFERED run={run} task={} stage=review engine=codex tier={tier}: offered, not delivered",
            request.task
        );
        println!(
            "Start a native subagent in Codex with a registered role, and give it exactly this message:"
        );
        println!(
            "  message: the text between the markers, byte for byte ({bytes} bytes, {digest})"
        );
        print!(
            "----- BEGIN MESSAGE -----\n{}----- END MESSAGE -----\n",
            offer.message
        );
        println!(
            "When the subagent returns, save its reply to a file and settle the offer:\n  {settle}"
        );
    }
}
