use crate::cmd::session::{AgentKind, TimeFilter, parse_duration_ago};
use crate::output::escape_text;

const USAGE: &str = "Usage: skim discover [--since <duration>] [--agent <name>] [--session latest] [--detail <commands|families|files>] [--json] [--debug] [--no-truncate]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Detail {
    Commands,
    Families,
    Files,
}

#[derive(Debug, Default)]
pub(super) struct DiscoverArgs {
    pub(super) filter: TimeFilter,
    pub(super) agent_filter: Option<AgentKind>,
    pub(super) detail: Option<Detail>,
    pub(super) json_output: bool,
    pub(super) debug_paths: bool,
    pub(super) no_truncate: bool,
}

pub(super) fn parse_args(args: &[String]) -> anyhow::Result<DiscoverArgs> {
    let mut parsed = DiscoverArgs::default();
    let mut no_truncate = false;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        match flag {
            "--since" | "--agent" | "--session" | "--detail" => {
                let Some(value) = inline
                    .or_else(|| args.next())
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                else {
                    anyhow::bail!("{} requires a value\n\n{USAGE}", escape_text(flag));
                };
                let invalid = |expected: &str| {
                    anyhow::anyhow!(
                        "{} expects {expected}; got '{}'\n\n{USAGE}",
                        escape_text(flag),
                        escape_text(value)
                    )
                };
                match flag {
                    "--since" => {
                        parsed.filter.since = Some(
                            parse_duration_ago(value)
                                .map_err(|_| invalid("a duration such as 7d"))?,
                        )
                    }
                    "--agent" => {
                        parsed.agent_filter = Some(
                            AgentKind::parse_cli_arg(value)
                                .map_err(|_| invalid("a supported agent"))?,
                        )
                    }
                    "--session" if value == "latest" => parsed.filter.latest_only = true,
                    "--session" => return Err(invalid("latest")),
                    _ => {
                        parsed.detail = Some(match value {
                            "commands" => Detail::Commands,
                            "families" => Detail::Families,
                            "files" => Detail::Files,
                            _ => return Err(invalid("commands, families or files")),
                        })
                    }
                }
            }
            _ => match arg {
                "--help" | "-h" => {}
                "--json" => parsed.json_output = true,
                "--debug" => parsed.debug_paths = true,
                "--no-truncate" => no_truncate = true,
                other => anyhow::bail!("unknown flag: '{}'\n\n{USAGE}", escape_text(other)),
            },
        }
    }
    parsed.no_truncate = no_truncate && parsed.detail == Some(Detail::Files);
    if parsed.debug_paths {
        crate::debug::force_enable_debug();
    }
    Ok(parsed)
}

fn help_text() -> String {
    let agents = AgentKind::all_supported()
        .iter()
        .map(AgentKind::cli_name)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{USAGE}\n\n\
        Measure possible token savings from tool results in session files.\n\
        --since <duration>     Set the time window (default: 24h).\n\
        --agent <name>         Select an agent: {agents}.\n\
        --session latest      Select the newest session.\n\
        --detail <section>    Show commands, families or files. Only files shows Read paths.\n\
        --json                Print one JSON report.\n\
        --debug               Show session paths on stderr. SKIM_DEBUG alone shows no paths.\n\
        --no-truncate         Do not cut Read paths. This has no effect outside --detail files.\n\
        --help, -h            Show this help.\n\n\
        Statuses: rewritable, raw by design, unhandled, already compact, served by skim.\n\
        Except for raw by design, statuses depend on PATH and the working folder.\n\
        A grammar abort can end the run."
    )
}

pub(super) fn print_help() {
    println!("{}", help_text());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> anyhow::Result<DiscoverArgs> {
        parse_args(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn unknown_flag_is_escaped_and_gives_usage() {
        let error = parse(&["--bad\nflag"]).unwrap_err().to_string();
        assert!(error.contains("--bad\\x0Aflag") && error.contains(USAGE));
        assert!(!error.contains("--bad\nflag"));
    }

    #[test]
    fn values_of_since_agent_and_detail_are_escaped() {
        for flag in ["--since", "--agent", "--detail", "--session"] {
            let error = parse(&[flag, "one\ntwo"]).unwrap_err().to_string();
            assert!(
                error.contains("one\\x0Atwo") && error.contains(USAGE),
                "{flag}"
            );
            assert!(!error.contains("one\ntwo"));
        }
    }

    #[test]
    fn detail_accepts_commands_families_and_files_only() {
        for (value, detail) in [
            ("commands", Detail::Commands),
            ("families", Detail::Families),
            ("files", Detail::Files),
        ] {
            assert_eq!(parse(&["--detail", value]).unwrap().detail, Some(detail));
        }
        assert!(parse(&["--detail", "command"]).is_err());
    }

    #[test]
    fn equals_forms_parse() {
        let args = parse(&[
            "--since=7d",
            "--agent=codex",
            "--session=latest",
            "--detail=files",
            "--json",
        ])
        .unwrap();
        assert_eq!(args.agent_filter, Some(AgentKind::CodexCli));
        assert_eq!(args.detail, Some(Detail::Files));
        assert!(args.filter.latest_only && args.json_output);
        assert!(args.filter.since.unwrap().elapsed().unwrap().as_secs() >= 7 * 86400);
        assert!(parse(&["--json=true"]).is_err());
    }

    #[test]
    fn value_flags_refuse_a_missing_or_dash_value() {
        for flag in ["--since", "--agent", "--session", "--detail"] {
            for args in [vec![flag], vec![flag, "--json"], vec![flag, ""]] {
                assert!(parse(&args).unwrap_err().to_string().contains(USAGE));
            }
            assert!(
                parse(&[&format!("{flag}=-value")])
                    .unwrap_err()
                    .to_string()
                    .contains(USAGE)
            );
        }
    }

    #[test]
    fn skim_debug_alone_shows_no_paths() {
        let _guard = crate::debug::DEBUG_TEST_LOCK.lock().unwrap();
        crate::debug::force_enable_debug();
        assert!(!parse(&[]).unwrap().debug_paths);
        assert!(parse(&["--debug"]).unwrap().debug_paths);
        crate::debug::reset_debug_for_tests();
    }

    #[test]
    fn no_truncate_acts_only_with_detail_files() {
        assert!(!parse(&["--no-truncate"]).unwrap().no_truncate);
        assert!(
            !parse(&["--no-truncate", "--detail=families"])
                .unwrap()
                .no_truncate
        );
        assert!(
            parse(&["--no-truncate", "--detail=files"])
                .unwrap()
                .no_truncate
        );
    }

    #[test]
    fn help_lists_six_agents_detail_values_and_limits() {
        let help = help_text();
        for agent in AgentKind::all_supported() {
            assert!(help.contains(agent.cli_name()));
        }
        for text in [
            "commands",
            "families",
            "files",
            "Read paths",
            "session paths",
            "grammar abort",
            "no effect",
            "PATH",
            "working folder",
            "served by skim",
            "raw by design",
            "already compact",
            "unhandled",
            "rewritable",
        ] {
            assert!(help.contains(text), "{text}");
        }
    }
}
