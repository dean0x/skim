//! Views of the cloud, network and database tools.
//!
//! A view of a run that passed leaves out only what the handler knows line by
//! line. Each other byte of the tool reaches the reader. All data here is
//! invented, and no test uses the network.
#![cfg(unix)]

use std::path::Path;
use std::process::Output;

use tempfile::TempDir;
mod common;

/// A line that no parser knows. It has no word such as `error`.
const CAUSE: &str = "cause-of-the-state-4711";

/// Run `skim <argv>` with a fake `tool` that prints `stdout` and `stderr` and
/// ends with `code`.
fn skim_with_stub(tool: &str, stdout: &str, stderr: &str, code: i32, argv: &[&str]) -> Output {
    let dir = TempDir::new().expect("tempdir");
    common::make_stub(dir.path(), tool, stdout, stderr, code);
    skim_in(dir.path(), argv)
}

fn skim_in(dir: &Path, argv: &[&str]) -> Output {
    common::skim_sandboxed_std(dir, &common::skim_bin())
        .args(argv)
        .env("PATH", common::stub_path(dir))
        .output()
        .expect("skim must start")
}

/// Run `skim <argv>` with a fake `tool` that writes its arguments to a file, one
/// on each line, and prints `stdout`. Returns the run and the arguments.
fn skim_with_recorder(tool: &str, stdout: &str, argv: &[&str]) -> (Output, String) {
    let dir = TempDir::new().expect("tempdir");
    let log = dir.path().join("args.log");
    let body = dir.path().join("body.txt");
    std::fs::write(&body, stdout).expect("write body");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{}'\ncat '{}'\n",
        log.display(),
        body.display()
    );
    common::write_stub_script(dir.path(), tool, &script);
    let run = skim_in(dir.path(), argv);
    let args = std::fs::read_to_string(&log).expect("the tool must run");
    (run, args)
}

/// Whether `skim rewrite` changes `command`. Each program of `programs` is on
/// `PATH`, so a missing program is not the reason for a refusal.
fn rewrites(command: &str, programs: &[&str]) -> bool {
    let dir = TempDir::new().expect("tempdir");
    for program in programs {
        common::make_stub(dir.path(), program, "", "", 0);
    }
    let argv: Vec<&str> = std::iter::once("rewrite")
        .chain(command.split(' '))
        .collect();
    skim_in(dir.path(), &argv).status.success()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// ============================================================================
// terraform
// ============================================================================

/// The lines of a plan that a reader can act on.
const PLAN_FACTS: &[&str] = &[
    "Note: Objects have changed outside of Terraform",
    "  # aws_instance.web has changed",
    "data.aws_ami.base: Read complete after 1s [id=ami-0invented]",
    "  # aws_instance.web must be replaced",
    "-/+ resource \"aws_instance\" \"web\" {",
    "      ~ ami  = \"ami-old\" -> \"ami-new\" # forces replacement",
    "Plan: 1 to add, 0 to change, 1 to destroy.",
    "Warning: Argument is deprecated",
    "Changes to Outputs:",
    "  ~ endpoint = \"old.example.test\" -> (known after apply)",
];

fn plan_text() -> String {
    let mut plan = String::from("data.aws_ami.base: Reading...\n");
    for n in 0..6 {
        plan.push_str(&format!(
            "aws_instance.worker[{n}]: Refreshing state... [id=i-000{n}]\n"
        ));
    }
    plan.push_str("module.net.aws_vpc.main[\"a b\"]: Refreshing state... [id=vpc-1]\n");
    plan.push_str(
        "\nTerraform used the selected providers to generate the following execution\n\
         plan. Resource actions are indicated with the following symbols:\n\
         -/+ destroy and then create replacement\n\n",
    );
    plan.push_str(&PLAN_FACTS.join("\n"));
    plan.push('\n');
    plan
}

#[test]
fn a_plan_view_leaves_out_only_the_progress_lines_and_the_legend() {
    let run = skim_with_stub("terraform", &plan_text(), "", 0, &["terraform", "plan"]);

    let out = text(&run.stdout);
    for fact in PLAN_FACTS {
        assert!(out.contains(fact), "lost `{fact}` in:\n{out}");
    }
    assert!(!out.contains("Refreshing state..."), "{out}");
    assert!(!out.contains("Reading..."), "{out}");
    assert!(!out.contains("Resource actions are indicated"), "{out}");
    assert!(
        out.starts_with("[skim] terraform: 11 progress and legend lines left out"),
        "{out}"
    );
}

#[test]
fn an_apply_view_keeps_ids_outputs_and_unknown_lines() {
    let mut apply = String::new();
    for n in 1..=9 {
        apply.push_str(&format!(
            "aws_instance.web: Still creating... [{n}0s elapsed]\n"
        ));
    }
    let facts = [
        "aws_instance.web: Creation complete after 1m32s [id=i-0invented]",
        "aws_instance.web (local-exec): Still creating the report",
        CAUSE,
        "Apply complete! Resources: 1 added, 0 changed, 0 destroyed.",
        "Outputs:",
        "note = <<EOT",
        "aws_instance.web: Reading...",
        "EOT",
    ];
    apply.push_str(&facts.join("\n"));
    apply.push('\n');

    let run = skim_with_stub("terraform", &apply, "", 0, &["terraform", "apply"]);

    let out = text(&run.stdout);
    for fact in facts {
        assert!(out.contains(fact), "lost `{fact}` in:\n{out}");
    }
    assert!(!out.contains("s elapsed]"), "{out}");
}

// ============================================================================
// aws
// ============================================================================

const AWS_JSON: &str = "{\n    \"Reservations\": [\n        {\n            \"Instances\": [\n                {\n                    \"InstanceId\": \"i-0invented\",\n                    \"State\": {\n                        \"Name\": \"stopped\"\n                    },\n                    \"StateReason\": {\n                        \"Message\": \"two  spaces stay\"\n                    },\n                    \"Ratio\": 1.50\n                }\n            ]\n        }\n    ],\n    \"NextToken\": \"page-2-token\"\n}\n";

const AWS_COMPACT: &str = "{\"Reservations\":[{\"Instances\":[{\"InstanceId\":\"i-0invented\",\"State\":{\"Name\":\"stopped\"},\"StateReason\":{\"Message\":\"two  spaces stay\"},\"Ratio\":1.50}]}],\"NextToken\":\"page-2-token\"}\n";

#[test]
fn an_aws_view_is_the_same_json_and_skim_adds_no_flag() {
    let (run, args) = skim_with_recorder("aws", AWS_JSON, &["aws", "ec2", "describe-instances"]);

    assert_eq!(text(&run.stdout), AWS_COMPACT);
    assert_eq!(args, "ec2\ndescribe-instances\n");
}

#[test]
fn a_typed_aws_output_format_stays_raw() {
    let run = skim_with_stub(
        "aws",
        AWS_JSON,
        "",
        0,
        &["aws", "ssm", "get-parameter", "--output", "text"],
    );

    assert_eq!(text(&run.stdout), AWS_JSON);
}

#[test]
fn an_object_that_aws_s3_prints_stays_raw() {
    let run = skim_with_stub(
        "aws",
        AWS_JSON,
        "",
        0,
        &["aws", "s3", "cp", "s3://invented/a.json", "-"],
    );

    assert_eq!(text(&run.stdout), AWS_JSON);
}

// ============================================================================
// curl
// ============================================================================

#[test]
fn a_curl_json_body_loses_only_its_whitespace() {
    let run = skim_with_stub(
        "curl",
        AWS_JSON,
        "",
        0,
        &["curl", "-s", "http://127.0.0.1:9/x"],
    );

    assert_eq!(text(&run.stdout), AWS_COMPACT);
}

#[test]
fn a_curl_text_body_stays_byte_for_byte() {
    let body = "line one\n\u{1b}[1mbold\u{1b}[0m\nAuthorization: a word of the body\nno line end";

    let run = skim_with_stub("curl", body, "", 0, &["curl", "-s", "http://127.0.0.1:9/x"]);

    assert_eq!(text(&run.stdout), body);
}

const VERBOSE: &str = "*   Trying 127.0.0.1:9...\n> GET /x HTTP/1.1\r\n> Authorization: Bearer invented-token\r\n> Cookie: sid=invented-cookie\r\n* [HTTP/2] [1] [authorization: Bearer invented-token]\n< HTTP/1.1 429 Too Many Requests\r\n< set-cookie: sid=invented-cookie; Path=/\r\n< Retry-After: 30\r\n* Added cookie sid=\"invented-cookie\" for domain 127.0.0.1, path /, expire 0\n";

/// [`VERBOSE`] with each credential masked.
const VERBOSE_MASKED: &str = "*   Trying 127.0.0.1:9...\n> GET /x HTTP/1.1\r\n> Authorization: ***\r\n> Cookie: ***\r\n* [HTTP/2] [1] [authorization: ***]\n< HTTP/1.1 429 Too Many Requests\r\n< set-cookie: ***\r\n< Retry-After: 30\r\n* Added cookie sid=\"***\" for domain 127.0.0.1, path /, expire 0\n";

#[test]
fn curl_verbose_text_stays_and_its_credentials_are_masked() {
    for code in [0, 22] {
        let run = skim_with_stub(
            "curl",
            "slow down\n",
            VERBOSE,
            code,
            &["curl", "-sv", "http://127.0.0.1:9/x"],
        );

        assert_eq!(run.status.code(), Some(code));
        assert_eq!(text(&run.stdout), "slow down\n");
        let err = text(&run.stderr);
        assert_eq!(
            err,
            format!(
                "[skim] curl: 5 credential values shown as ***. SKIM_PASSTHROUGH=1 shows them\n{VERBOSE_MASKED}"
            )
        );
    }
}

#[test]
fn curl_included_headers_stay_and_their_credentials_are_masked() {
    let stdout = "HTTP/1.1 302 Found\r\nSet-Cookie: a=invented-1\r\n\r\nHTTP/1.1 200 OK\r\nServer: invented\r\nAuthorization: Bearer invented-2\r\n\r\nSet-Cookie: a line of the body\n";

    let run = skim_with_stub(
        "curl",
        stdout,
        "",
        0,
        &["curl", "-siL", "http://127.0.0.1:9/x"],
    );

    assert_eq!(
        text(&run.stdout),
        "HTTP/1.1 302 Found\r\nSet-Cookie: ***\r\n\r\nHTTP/1.1 200 OK\r\nServer: invented\r\nAuthorization: ***\r\n\r\nSet-Cookie: a line of the body\n"
    );
    assert!(text(&run.stderr).contains("2 credential values"));
}

/// curl prints one answer after the other. A body can end without a newline.
#[test]
fn curl_masks_the_headers_of_each_address() {
    let answer = |n: usize, body: &str| {
        format!("HTTP/1.1 200 OK\r\nSet-Cookie: a=invented-{n}\r\nServer: x\r\n\r\n{body}")
    };
    let first = "{\"id\":1}";
    let body = "Set-Cookie: a line of the body\n";
    let stdout = format!(
        "{}{}{}",
        answer(1, first),
        answer(2, body),
        answer(3, first)
    );
    let argv = [
        "curl",
        "-si",
        "http://127.0.0.1:9/x",
        "http://127.0.0.1:9/y",
    ];

    let run = skim_with_stub("curl", &stdout, "", 0, &argv);

    let mut expected = stdout.clone();
    for n in 1..=3 {
        expected = expected.replace(&format!("a=invented-{n}"), "***");
    }
    assert_eq!(text(&run.stdout), expected);
    assert!(text(&run.stderr).contains("3 credential values"));

    // Only the second address has `-i` (`--next`).
    let stdout = format!("{first}{}", answer(1, first));

    let run = skim_with_stub("curl", &stdout, "", 0, &argv);

    assert_eq!(text(&run.stdout), stdout.replace("a=invented-1", "***"));
}

/// A body that shows an answer as an example is no answer.
#[test]
fn curl_leaves_an_example_answer_in_a_body() {
    let stdout = "# Login\n\nHTTP/1.1 200 OK\nSet-Cookie: sid=example\n\nDone.\n";

    let run = skim_with_stub(
        "curl",
        stdout,
        "",
        0,
        &["curl", "-s", "http://127.0.0.1:9/x"],
    );

    assert_eq!(text(&run.stdout), stdout);
}

/// The headers of `-i` end each line with CRLF. So an example with other line ends is a
/// part of the body.
#[test]
fn curl_leaves_an_example_answer_below_included_headers() {
    let answer = |cookie: &str| format!("HTTP/1.1 200 OK\r\nSet-Cookie: {cookie}\r\n\r\n");
    let example = "# Login\n\nHTTP/1.1 200 OK\nSet-Cookie: sid=<session>\nX-Api-Key: your-key\n\n";
    let stdout = format!(
        "{}{example}{}ok",
        answer("a=invented"),
        answer("b=invented")
    );

    let run = skim_with_stub(
        "curl",
        &stdout,
        "",
        0,
        &[
            "curl",
            "-si",
            "http://127.0.0.1:9/x",
            "http://127.0.0.1:9/y",
        ],
    );

    assert_eq!(
        text(&run.stdout),
        format!("{}{example}{}ok", answer("***"), answer("***"))
    );
    assert!(text(&run.stderr).contains("2 credential values"));
}

#[test]
fn curl_masks_the_values_of_the_common_api_key_headers() {
    let names = [
        "X-Api-Key",
        "Api-Key",
        "X-Auth-Token",
        "Private-Token",
        "X-Goog-Api-Key",
        "X-Vault-Token",
        "X-Amz-Security-Token",
    ];
    let trace: String = names
        .iter()
        .map(|name| format!("> {name}: invented-key\r\n"))
        .collect();

    let run = skim_with_stub(
        "curl",
        "ok\n",
        &trace,
        0,
        &["curl", "-sv", "http://127.0.0.1:9/x"],
    );

    let err = text(&run.stderr);
    assert!(!err.contains("invented-key"), "{err}");
    assert!(err.contains("7 credential values"), "{err}");
}

#[test]
fn a_curl_wrapper_masks_the_credentials() {
    use std::os::unix::process::CommandExt;

    let dir = TempDir::new().expect("tempdir");
    common::make_stub(dir.path(), "curl", "ok\n", VERBOSE, 0);

    let run = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .arg0("curl")
        .args(["-sv", "http://127.0.0.1:9/x"])
        .env("PATH", common::stub_path(dir.path()))
        .output()
        .expect("skim must start");

    assert_eq!(text(&run.stdout), "ok\n");
    assert!(
        !text(&run.stderr).contains("invented-"),
        "{}",
        text(&run.stderr)
    );
}

/// `--stderr -`, `-c -` and `-D /dev/stderr` move credentials to another stream.
#[test]
fn curl_masks_the_credentials_in_each_stream() {
    let trace_on_stdout = "  % Total    % Received\n\r  0     0    0     0*   Trying 127.0.0.1:9...\n> GET /x HTTP/1.1\r\n> Authorization: Bearer invented-1\r\n";
    let headers_on_stdout =
        "  % Total    % Received\n\r  0     0 HTTP/1.1 200 OK\r\nSet-Cookie: sid=invented-2\r\n";
    let cookie_jar = "ok\n# Netscape HTTP Cookie File\n# https://curl.se/docs/http-cookies.html\n\n127.0.0.1\tFALSE\t/\tFALSE\t0\tsid\tinvented-3\n#HttpOnly_127.0.0.1\tFALSE\t/\tTRUE\t0\tid\tinvented-4\n";
    let headers_on_stderr = "HTTP/1.1 200 OK\r\nSet-Cookie: sid=invented-5\r\n\r\n";

    for (stdout, stderr) in [
        (trace_on_stdout, ""),
        (headers_on_stdout, ""),
        (cookie_jar, ""),
        ("ok\n", headers_on_stderr),
    ] {
        let run = skim_with_stub(
            "curl",
            stdout,
            stderr,
            0,
            &["curl", "-v", "http://127.0.0.1:9/x"],
        );

        let shown = format!("{}{}", text(&run.stdout), text(&run.stderr));
        assert!(!shown.contains("invented-"), "{shown}");
        assert!(shown.contains("credential value"), "{shown}");
    }
}

#[test]
fn curl_passthrough_gives_the_text_of_curl() {
    let dir = TempDir::new().expect("tempdir");
    common::make_stub(dir.path(), "curl", "ok\n", VERBOSE, 0);

    let run = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(["curl", "-sv", "http://127.0.0.1:9/x"])
        .env("PATH", common::stub_path(dir.path()))
        .env("SKIM_PASSTHROUGH", "1")
        .output()
        .expect("skim must start");

    assert_eq!(text(&run.stderr), VERBOSE);
}

// ============================================================================
// wget
// ============================================================================

fn wget_log() -> String {
    let mut log = String::from(
        "--2026-01-01 10:00:00--  http://files.example.test/a.bin\n\
         HTTP request sent, awaiting response... 200 OK\n\
         Length: 307200 (300K) [application/octet-stream]\n\
         Saving to: 'a.bin'\n\n",
    );
    for block in 0..6 {
        log.push_str(&format!(
            "{:>6}K .......... .......... .......... .......... .......... {:>3}% 1.2M 0s\n",
            block * 50,
            (block + 1) * 16
        ));
    }
    log.push_str(&format!("{CAUSE}\n"));
    log.push_str("\n2026-01-01 10:00:01 (1.2 MB/s) - 'a.bin' saved [307200/307200]\n\n");
    log
}

#[test]
fn a_wget_log_loses_only_its_progress_lines() {
    let run = skim_with_stub(
        "wget",
        "",
        &wget_log(),
        0,
        &["wget", "http://files.example.test/a.bin"],
    );

    let err = text(&run.stderr);
    let kept: String = wget_log()
        .split_inclusive('\n')
        .filter(|line| !line.contains(".........."))
        .collect();
    assert_eq!(
        err,
        format!("[skim] wget: 6 progress lines left out. SKIM_PASSTHROUGH=1 shows them\n{kept}")
    );
}

#[test]
fn a_wget_body_on_stdout_stays_byte_for_byte() {
    let body = "HTTP request sent, ERROR 500: a word of the file\n     0K ....\n";

    let run = skim_with_stub(
        "wget",
        body,
        "",
        0,
        &["wget", "-O-", "http://files.example.test/a.txt"],
    );

    assert_eq!(text(&run.stdout), body);
}

#[test]
fn a_failed_wget_run_keeps_each_line() {
    let run = skim_with_stub(
        "wget",
        "",
        &wget_log(),
        8,
        &["wget", "http://files.example.test/a.bin"],
    );

    assert_eq!(run.status.code(), Some(8));
    assert_eq!(text(&run.stderr), wget_log());
}

// ============================================================================
// dig and nslookup
// ============================================================================

fn dig_answer(status: &str) -> String {
    format!(
        "\n; <<>> DiG 9.10.6 <<>> api.example.test\n\
         ;; global options: +cmd\n\
         ;; Got answer:\n\
         ;; ->>HEADER<<- opcode: QUERY, status: {status}, id: 28925\n\
         ;; flags: qr rd ra; QUERY: 1, ANSWER: 1, AUTHORITY: 0, ADDITIONAL: 1\n\
         \n\
         ;; OPT PSEUDOSECTION:\n\
         ; EDNS: version: 0, flags:; udp: 1232\n\
         ;; QUESTION SECTION:\n\
         ;api.example.test.\t\tIN\tA\n\
         \n\
         ;; ANSWER SECTION:\n\
         api.example.test.\t267\tIN\tA\t192.0.2.10\n\
         \n\
         ;; Query time: 5 msec\n\
         ;; SERVER: 192.0.2.1#53(192.0.2.1)\n\
         ;; WHEN: Thu Jan 01 10:00:00 UTC 2026\n\
         ;; MSG SIZE  rcvd: 72\n\n"
    )
}

#[test]
fn a_dig_view_keeps_the_status_the_records_and_the_server() {
    let run = skim_with_stub(
        "dig",
        &dig_answer("NOERROR"),
        "",
        0,
        &["dig", "api.example.test"],
    );

    let out = text(&run.stdout);
    for fact in [
        "status: NOERROR",
        "flags: qr rd ra;",
        ";api.example.test.\t\tIN\tA",
        "api.example.test.\t267\tIN\tA\t192.0.2.10",
        ";; Query time: 5 msec",
        ";; SERVER: 192.0.2.1#53(192.0.2.1)",
    ] {
        assert!(out.contains(fact), "lost `{fact}` in:\n{out}");
    }
    assert!(!out.contains("MSG SIZE"), "{out}");
    assert!(out.starts_with("[skim] dig: "), "{out}");
}

#[test]
fn a_dig_answer_that_is_not_noerror_stays_raw() {
    let answer = dig_answer("SERVFAIL");

    let run = skim_with_stub("dig", &answer, "", 0, &["dig", "api.example.test"]);

    assert_eq!(text(&run.stdout), answer);
}

#[test]
fn a_dig_answer_with_an_unknown_line_stays_raw() {
    let answer = format!("{};; {CAUSE}\n", dig_answer("NOERROR"));

    let run = skim_with_stub("dig", &answer, "", 0, &["dig", "api.example.test"]);

    assert_eq!(text(&run.stdout), answer);
}

#[test]
fn nslookup_gives_its_own_text_and_is_not_rewritten() {
    let stdout = "Server:\t\t192.0.2.1\nAddress:\t192.0.2.1#53\n\n** server can't find api.example.test: SERVFAIL\n\n";

    let run = skim_with_stub("nslookup", stdout, "", 0, &["nslookup", "api.example.test"]);

    assert_eq!(text(&run.stdout), stdout);
    assert!(!rewrites("nslookup api.example.test", &["nslookup"]));
}

// ============================================================================
// Databases
// ============================================================================

const PSQL_TABLE: &str = "  id |    state     |          note          \n-----+--------------+------------------------\n   1 | ready        | a | b\n   2 |   indented   | \n  30 | stopped      | disk of the node full\n(3 rows)\n\n";

#[test]
fn a_psql_view_drops_only_the_padding_of_the_table() {
    let run = skim_with_stub("psql", PSQL_TABLE, "", 0, &["psql", "-c", "select 1"]);

    assert_eq!(
        text(&run.stdout),
        "id\tstate\tnote\n1\tready\ta | b\n2\t  indented\t\n30\tstopped\tdisk of the node full\n(3 rows)\n"
    );
}

#[test]
fn a_psql_output_that_is_not_one_whole_table_stays_raw() {
    let two_results = format!("{PSQL_TABLE}{PSQL_TABLE}");
    let line_break_in_cell =
        " id |   note    \n----+-----------\n  1 | first    +\n    | second\n(1 row)\n\n";
    let other_footer = format!("{PSQL_TABLE}Time: 0.512 ms\n{CAUSE}\n");

    for table in [
        two_results.as_str(),
        line_break_in_cell,
        other_footer.as_str(),
    ] {
        let run = skim_with_stub("psql", table, "", 0, &["psql", "-c", "select 1"]);

        assert_eq!(text(&run.stdout), table);
    }
}

#[test]
fn sqlite3_and_mysql_get_the_typed_arguments_and_give_their_own_text() {
    for (tool, argv, typed) in [
        (
            "sqlite3",
            vec!["sqlite3", "app.db", "select 1"],
            "app.db\nselect 1\n",
        ),
        (
            "mysql",
            vec!["mysql", "-t", "-e", "select 1"],
            "-t\n-e\nselect 1\n",
        ),
    ] {
        let stdout = "+----+\n| id |\n+----+\n|  1 |\n+----+\n";

        let (run, args) = skim_with_recorder(tool, stdout, &argv);

        assert_eq!(text(&run.stdout), stdout, "{tool}");
        assert_eq!(args, typed, "{tool}");
    }
    assert!(!rewrites("sqlite3 app.db .tables", &["sqlite3"]));
    assert!(!rewrites("mysql -e status", &["mysql"]));
}
