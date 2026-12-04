mod apply;
mod commands;
mod error;
mod memory;
mod model;
mod plan;
mod repo;
mod transaction;
mod util;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Arg, ArgAction, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};

use crate::apply::ApplyOptions;
use crate::error::Error;
use crate::model::{ApplyOutput, Plan};
use crate::plan::{PlanLimits, PlanOptions};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
}

#[derive(Debug, Parser)]
#[command(
    name = "r2m",
    version,
    about = "从 Git 仓库提炼、增量维护设计理据记忆",
    long_about = "r2m 负责读取 Git、计算增量、校验引用、渲染记忆并以可恢复的方式落盘。\n语义提炼由 Claude Code 会话完成：先 plan，再写 entries.json，最后 apply。"
)]
struct Cli {
    /// 目标仓库路径（默认从当前目录向上发现）
    #[arg(long, global = true, value_name = "PATH")]
    repo: Option<PathBuf>,

    /// 输出格式
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// 计算增量并写出 plan.json、diff.patch、history.jsonl
    Plan {
        /// 限制未覆盖文件的发现范围；可重复
        #[arg(long = "scope", value_name = "GLOB", action = clap::ArgAction::Append)]
        scope: Vec<String>,

        /// 补充材料文件；可重复
        #[arg(long = "extra", value_name = "FILE", action = clap::ArgAction::Append)]
        extra: Vec<PathBuf>,

        /// 把所有待复核记忆纳入本次复核
        #[arg(long)]
        review_pending: bool,

        /// 将 plan.json 写到指定文件
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,

        /// plan.json 内最多保留的提交数
        #[arg(long, default_value_t = 300, value_name = "N")]
        max_commits: usize,

        /// plan.json 内提交消息合计上限（字节）
        #[arg(long, default_value_t = 524288, value_name = "BYTES")]
        max_commit_message_bytes: usize,

        /// 单个文件补丁的最大行数
        #[arg(long, default_value_t = 400, value_name = "N")]
        max_patch_lines: usize,

        /// plan.json 内补丁合计上限（字节）
        #[arg(long, default_value_t = 1048576, value_name = "BYTES")]
        max_patch_bytes: usize,

        /// plan.json 内未覆盖文件的最大条数
        #[arg(long, default_value_t = 2000, value_name = "N")]
        max_uncovered_files: usize,
    },

    /// 校验并提交 entries.json，成功后推进基线
    Apply {
        /// entries.json 路径（默认 work/entries.json）
        #[arg(long, value_name = "FILE")]
        entries: Option<PathBuf>,

        /// plan.json 路径（默认 work/plan.json）
        #[arg(long, value_name = "FILE")]
        plan: Option<PathBuf>,

        /// 只校验并报告将写入的内容，不写文件、不推进基线
        #[arg(long)]
        dry_run: bool,
    },

    /// 显示基线、HEAD、记忆数、中断提交与工作区状态
    Status,

    /// 列出 scope 匹配给定路径的现行/待复核记忆
    Lookup {
        /// 要查询的文件路径
        #[arg(value_name = "PATH", required = true)]
        paths: Vec<String>,
    },

    /// 输出全部记忆（含已替代/已停用）的完整 frontmatter
    Dump,

    /// 校验全部记忆引用、索引与 rules 同步、状态交叉引用
    Verify,

    /// 前滚一次中断的提交
    Recover,
}

const TOP_HELP_TEMPLATE: &str = "{before-help}{about-with-newline}\n用法: {usage}\n\n命令:\n{subcommands}\n\n选项:\n{options}{after-help}";
const HELP_TEMPLATE: &str =
    "{before-help}{about-with-newline}\n用法: {usage}\n\n选项:\n{options}{after-help}";
const POSITIONAL_HELP_TEMPLATE: &str = "{before-help}{about-with-newline}\n用法: {usage}\n\n参数:\n{positionals}\n\n选项:\n{options}{after-help}";

fn localize_help(cmd: clap::Command) -> clap::Command {
    let has_subcommands = cmd.get_subcommands().next().is_some();
    let has_positionals = cmd.get_positionals().next().is_some();
    let template = if has_subcommands {
        TOP_HELP_TEMPLATE
    } else if has_positionals {
        POSITIONAL_HELP_TEMPLATE
    } else {
        HELP_TEMPLATE
    };
    let mut cmd = cmd
        .help_template(template)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true);
    for subcommand in cmd.get_subcommands_mut() {
        let owned = std::mem::replace(subcommand, clap::Command::new(""));
        *subcommand = localize_help(owned);
    }
    cmd
}

fn main() -> ExitCode {
    let mut command = Cli::command()
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .global(true)
                .action(ArgAction::Help)
                .help("显示帮助"),
        )
        .arg(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::Version)
                .help("显示版本"),
        );
    command = localize_help(command);
    let matches = command.get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("错误：{}", err.message);
            ExitCode::from(err.exit_code() as u8)
        }
    }
}

fn run(cli: Cli) -> std::result::Result<ExitCode, Error> {
    match cli.command {
        Commands::Plan {
            scope,
            extra,
            review_pending,
            out,
            max_commits,
            max_commit_message_bytes,
            max_patch_lines,
            max_patch_bytes,
            max_uncovered_files,
        } => {
            let limits = PlanLimits {
                max_commits,
                max_commit_message_bytes,
                max_patch_lines,
                max_patch_bytes,
                max_uncovered_files,
            };
            validate_limits(&limits)?;
            let plan = plan::run_plan(PlanOptions {
                repo: cli.repo,
                scope,
                extra,
                review_pending,
                out,
                limits,
            })?;
            match cli.format {
                OutputFormat::Json => {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                }
                OutputFormat::Text => print!("{}", plan_text(&plan)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Apply {
            entries,
            plan,
            dry_run,
        } => {
            let output = apply::run_apply(ApplyOptions {
                repo: cli.repo,
                entries,
                plan,
                dry_run,
            })?;
            match cli.format {
                OutputFormat::Json => {
                    println!("{}", serde_json::to_string_pretty(&output)?);
                }
                OutputFormat::Text => print!("{}", apply_text(&output)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Status => {
            let status = commands::run_status(commands::StatusOptions { repo: cli.repo })?;
            match cli.format {
                OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&status)?),
                OutputFormat::Text => print!("{}", commands::status_text(&status)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Lookup { paths } => {
            let memories = commands::run_lookup(cli.repo, &paths)?;
            match cli.format {
                OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&memories)?),
                OutputFormat::Text => print!("{}", commands::lookup_text(&memories)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Dump => {
            let memories = commands::run_dump(cli.repo)?;
            match cli.format {
                OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&memories)?),
                OutputFormat::Text => print!("{}", commands::dump_text(&memories)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Verify => {
            let verify = commands::run_verify(cli.repo)?;
            match cli.format {
                OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&verify)?),
                OutputFormat::Text => print!("{}", commands::verify_text(&verify)),
            }
            if verify.ok {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(1))
            }
        }
        Commands::Recover => {
            let recovered = commands::run_recover(cli.repo)?;
            match cli.format {
                OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&recovered)?),
                OutputFormat::Text => {
                    if let Some(r) = &recovered.recovered {
                        println!(
                            "已前滚中断提交：{} → {}（{} 个操作）",
                            r.from
                                .as_deref()
                                .map(crate::util::short_sha)
                                .unwrap_or_else(|| "无".to_string()),
                            crate::util::short_sha(&r.to),
                            r.ops
                        );
                    } else {
                        println!("没有需要前滚的中断提交。");
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn validate_limits(limits: &PlanLimits) -> std::result::Result<(), Error> {
    if limits.max_commits == 0
        || limits.max_commit_message_bytes == 0
        || limits.max_patch_lines == 0
        || limits.max_patch_bytes == 0
        || limits.max_uncovered_files == 0
    {
        return Err(Error::usage("上限参数必须大于 0"));
    }
    Ok(())
}

fn plan_text(plan: &Plan) -> String {
    let mut out = String::new();
    let status_label = match plan.status.as_str() {
        "initial" => "首次（initial）",
        "incremental" => "增量（incremental）",
        "no-change" => "无变更（no-change）",
        "rebuild" => "重建（rebuild）",
        other => other,
    };
    out.push_str(&format!("计划状态：{status_label}\n"));
    if let Some(code) = &plan.reason_code {
        out.push_str(&format!("原因码：{code}\n"));
    }
    if let Some(reason) = &plan.reason {
        out.push_str(&format!("原因：{reason}\n"));
    }
    let baseline = plan
        .baseline
        .as_ref()
        .map(|b| b.head_short.clone())
        .unwrap_or_else(|| "无".to_string());
    out.push_str(&format!(
        "基线：{} → {}（{}）\n",
        baseline, plan.head_short, plan.head
    ));
    out.push_str(&format!(
        "变更：提交 {} 条，文件 {} 个，未覆盖文件 {} 个，补充材料变化 {} 个\n",
        plan.summary.commits,
        plan.summary.changed_files,
        plan.summary.uncovered_files,
        plan.summary.extra_inputs_changed
    ));
    out.push_str(&format!(
        "记忆：现行 {} 条，受影响 {} 条，需处理 {} 条，纯改名 {} 条，未触及 {} 条\n",
        plan.summary.current_memories,
        plan.summary.affected_memories,
        plan.summary.requiring_action,
        plan.summary.mechanical_only,
        plan.summary.untouched_memories
    ));
    if plan.status == "no-change" {
        out.push_str("提炼条目数 0，记忆写入数 0。\n");
    }
    if !plan.memories.mechanical.is_empty() {
        out.push_str("机械改名：\n");
        for item in &plan.memories.mechanical {
            out.push_str(&format!(
                "  {}：{} → {}（{}）\n",
                item.id,
                item.from,
                item.to,
                item.r#where.join("、")
            ));
        }
    }
    if !plan.memories.affected.is_empty() {
        out.push_str("受影响记忆：\n");
        for item in &plan.memories.affected {
            out.push_str(&format!(
                "  {} [{}] {}\n",
                item.id,
                item.status,
                if item.requires_action {
                    "需处理"
                } else {
                    "仅机械改名"
                }
            ));
            for reason in &item.reasons {
                out.push_str(&format!("    - {}：{}\n", reason.code, reason.detail));
            }
        }
    }
    for warning in &plan.warnings {
        out.push_str(&format!("告警：{warning}\n"));
    }
    out.push_str(&format!("计划文件：{}\n", plan.artifacts.plan_file));
    out
}

fn apply_text(output: &ApplyOutput) -> String {
    let mut out = String::new();
    if output.status == "no-op" {
        out.push_str("提交状态：无操作（no-op）\n");
        out.push_str("提炼条目数 0，记忆写入数 0，写入 0 个文件。\n");
        return out;
    }
    let dry_run = output.status == "dry-run";
    out.push_str(if dry_run {
        "提交状态：试运行（dry-run，未写入任何文件）\n"
    } else {
        "提交状态：已提交（committed）\n"
    });
    out.push_str(&format!(
        "基线：{} → {}\n",
        output
            .baseline
            .from
            .as_deref()
            .map(crate::util::short_sha)
            .unwrap_or_else(|| "无".to_string()),
        crate::util::short_sha(&output.baseline.to)
    ));
    out.push_str(&format!(
        "提炼条目数：{}（新建 {}，修订 {}，确认 {}，待复核 {}，替代 {}，停用 {}）\n",
        output.entries.total,
        output.entries.created,
        output.entries.revised,
        output.entries.confirmed,
        output.entries.needs_review,
        output.entries.superseded,
        output.entries.retired
    ));
    if dry_run {
        out.push_str(&format!(
            "将写入记忆文件：{}（新建/改写 {}，删除 {}）\n",
            output.writes.memory_files_written + output.writes.memory_files_deleted,
            output.writes.memory_files_written,
            output.writes.memory_files_deleted
        ));
        out.push_str(&format!(
            "将写入派生文件：{}；合计：{} 个文件\n",
            output.writes.derived_files_written, output.writes.total
        ));
    } else {
        out.push_str(&format!(
            "记忆写入数：{}（写入 {}，删除 {}）\n",
            output.writes.memory_files_written + output.writes.memory_files_deleted,
            output.writes.memory_files_written,
            output.writes.memory_files_deleted
        ));
        out.push_str(&format!(
            "派生文件写入：{}；总写入：{} 个文件\n",
            output.writes.derived_files_written, output.writes.total
        ));
    }
    out.push_str(&format!("未触及记忆：{} 条\n", output.untouched_memories));
    if !output.mechanical_renames.is_empty() {
        out.push_str("自动改名：\n");
        for item in &output.mechanical_renames {
            out.push_str(&format!("  {}：{} → {}\n", item.id, item.from, item.to));
        }
    }
    if !output.auto_needs_review.is_empty() {
        out.push_str("自动待复核：\n");
        for item in &output.auto_needs_review {
            out.push_str(&format!("  {}：{}\n", item.id, item.note));
        }
    }
    if let Some(r) = &output.recovered {
        out.push_str(&format!(
            "已前滚中断提交：{} → {}（{} 个操作）\n",
            r.from
                .as_deref()
                .map(crate::util::short_sha)
                .unwrap_or_else(|| "无".to_string()),
            crate::util::short_sha(&r.to),
            r.ops
        ));
    }
    out
}
