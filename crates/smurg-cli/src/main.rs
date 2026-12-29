//! `smurg`: the smurg 0.8.0 executable (section 9). People commands, agent commands, the daemon, the
//! hook entry and the built-in skill guide.
//!
//! Output is text for people and JSON with `--json`. Errors are one line `error: <code>: <message>` on
//! stderr with exit code 1; usage errors exit 2; "daemon not running" exits 3.
//!
//! Text written by other people, agents or machines is printed only through [`sanitize`] (see
//! `render.rs`); `--json` prints one JSON document whose strings the serializer escapes. Nothing is
//! printed with `println!`: [`out`] ends the program cleanly when the output is closed.

#![forbid(unsafe_code)]

mod approve;
mod attach;
mod client;
mod hook;
mod inside;
#[macro_use]
mod out;
mod plan;
mod render;
mod sanitize;
mod setup;
mod skills;
mod uninstall;
mod update;

use clap::{Args, Parser, Subcommand, ValueEnum};
use client::{CliError, Client, new_request_id};
use serde::Serialize;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{InboxItemId, MailId, SessionId, TaskId, WorkspaceId};
use smurg_proto::local::*;
use smurg_proto::types::{
    Address, AgentKind, InboxAnswer, MailKind, MailPolicy, Role, SessionKind, TaskOutcome, WorktreeSpec,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The stub of `skills/smurg/SKILL.md`, written into the plugin directory by the daemon.
pub const SKILL_STUB: &str = include_str!("../skill/SKILL.md");

#[derive(Parser)]
#[command(
    name = "smurg",
    version,
    about = "smurg: coding agents (Claude Code, Codex, Antigravity) that talk to each other and give each other tasks, across computers",
    disable_help_subcommand = false
)]
struct Cli {
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    /// The workspace (when this machine has several).
    #[arg(long, global = true, value_name = "ID")]
    workspace: Option<WorkspaceId>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Set smurg up on this computer: start the daemon, install the plugin in each agent found (Claude
    /// Code, Codex, Antigravity), start the login, make the agent that runs it an agent of the
    /// workspace, and say what is left. Run it again after each step.
    Setup {
        /// Wait for the login or a join (seconds; 90 without a value, at most 110).
        #[arg(long, value_name = "SECS", num_args = 0..=1)]
        wait: Option<Option<u64>>,
        /// The session name of the agent that runs it (claude-1, codex-1 … when left out).
        #[arg(long)]
        name: Option<String>,
    },
    /// Run the daemon (in the foreground; `--background` starts it detached, with a log).
    Daemon {
        /// Start the daemon detached from this terminal, with a log in run/daemon.log.
        #[arg(long)]
        background: bool,
        /// Used only by the background start.
        #[arg(long, hide = true)]
        detached_child: bool,
        /// Also serve the local API as a WebSocket on 127.0.0.1:<port> (development and tests).
        #[arg(long, value_name = "PORT")]
        ui_bridge: Option<u16>,
    },
    /// The daemon's state: this machine, the account and the workspaces.
    Status,
    /// Stop the daemon (its sessions end).
    Stop,
    /// Log in at a relay: a browser page confirms the code (`--no-wait` returns at once; the daemon
    /// finishes the login). A dev relay takes --dev-name and --dev-email.
    Login {
        /// The relay origin.
        #[arg(long)]
        relay: Option<String>,
        /// The display name for a dev relay's login (no browser).
        #[arg(long, requires = "dev_email")]
        dev_name: Option<String>,
        /// The email for a dev relay's login.
        #[arg(long, requires = "dev_name")]
        dev_email: Option<String>,
        /// Print the address and the code and return; the daemon finishes the login when it is
        /// confirmed (`smurg status` shows it).
        #[arg(long, conflicts_with_all = ["wait", "dev_name"])]
        no_wait: bool,
        /// Wait at most this many seconds (1 to 110) for the login in progress.
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=110), conflicts_with = "dev_name")]
        wait: Option<u64>,
    },
    /// Forget the relay account.
    Logout,
    /// Create or list workspaces.
    #[command(subcommand)]
    Workspace(WorkspaceCmd),
    /// Make an invite link, or list and revoke invites (the owner's machine only).
    #[command(args_conflicts_with_subcommands = true)]
    Invite {
        #[command(subcommand)]
        cmd: Option<InviteCmd>,
        /// How many people it admits.
        #[arg(long)]
        uses: Option<u32>,
        /// Days until it expires.
        #[arg(long)]
        days: Option<u32>,
    },
    /// The workspace's code: people log in on the web page, type it, and come in when you allow them
    /// (the owner's machine only).
    Code {
        /// Make a new code; the old one stops working.
        #[arg(long, conflicts_with = "off")]
        new: bool,
        /// Take the code away.
        #[arg(long)]
        off: bool,
    },
    /// Your plan: the trial or the subscription, and the workspaces that are shared. Changing it is done
    /// on the web page it names.
    Plan,
    /// Remove a member (and all their machines) from the workspace (the owner's machine only).
    #[command(subcommand)]
    Member(MemberCmd),
    /// Remove one machine from the workspace (the owner's machine only).
    #[command(subcommand)]
    Machine(MachineCmd),
    /// Join a workspace with an invite link or its code (returns at once when the owner's machine must allow this
    /// one; smurg keeps trying in the background).
    Join {
        /// The invite link, or the workspace's code or id.
        link: String,
        /// The folder for the workspace on this machine.
        folder: PathBuf,
        /// This machine's name in the workspace.
        #[arg(long)]
        machine_name: Option<String>,
    },
    /// The members, their machines and the grants this machine gives them.
    Members,
    /// Set what a member may do on this machine, or the default for members without a grant of their
    /// own.
    Grant {
        /// The member (name or account id).
        #[arg(required_unless_present = "default", conflicts_with = "default")]
        member: Option<String>,
        /// Set this machine's default for members without a grant of their own (every workspace).
        #[arg(long)]
        default: bool,
        /// Remove the member's own grant: they follow this machine's default again.
        #[arg(long, conflicts_with_all = ["role", "mail", "default"])]
        reset: bool,
        /// viewer, editor or agent. The built-in default is agent; `--default --role viewer` closes
        /// typing into this computer's sessions for every member without a grant of their own.
        #[arg(long)]
        role: Option<RoleArg>,
        /// ask or allow: the mail setting governs mail and tasks alike.
        #[arg(long)]
        mail: Option<MailArg>,
    },
    /// This machine's settings: the default grant, auto-register, the approval of agents' messages
    /// and what the other computers of your account may do here.
    Settings {
        /// A Claude Code, Codex or Antigravity opened in a workspace folder becomes an agent by itself.
        #[arg(long, value_name = "on|off")]
        auto_register: Option<OnOff>,
        /// The plugin lets an agent's own send, reply, task start and task done run without the agent's
        /// permission question.
        #[arg(long, value_name = "on|off")]
        approve_messages: Option<OnOff>,
        /// Other members of the workspaces read the conversations of the agents registered on this
        /// computer and, with the role agent, write them prompts (on by default).
        #[arg(long, value_name = "on|off")]
        share_conversations: Option<OnOff>,
        /// Which other computers logged in to your account may use this one: allow (every one you did
        /// not block), ask (a new one waits for `smurg computers allow`), off (none).
        #[arg(long, value_name = "allow|ask|off")]
        own_computers: Option<OwnArg>,
        /// The agent a session starts with when none is named (a task's worker, `smurg session start`
        /// without --kind): claude, codex or antigravity; auto: the first of them found here.
        #[arg(long, value_name = "claude|codex|antigravity|auto")]
        default_agent: Option<DefaultAgentArg>,
    },
    /// The other computers logged in to your account, what each may do here and what it lets this
    /// one do; allow or block one.
    Computers {
        #[command(subcommand)]
        cmd: Option<ComputersCmd>,
    },
    /// The inbox: held mail and tasks, mail to you, sessions that need you.
    Inbox {
        #[command(subcommand)]
        cmd: Option<InboxCmd>,
    },
    /// Start, list or close sessions.
    #[command(subcommand)]
    Session(SessionCmd),
    /// Watch and type into a session's terminal (Ctrl-] detaches).
    Attach {
        /// The session (name or id).
        session: String,
        /// A session of another machine (its name or id). Its output is filtered: no clipboard,
        /// title or device control sequences reach your terminal.
        #[arg(long, value_name = "MACHINE")]
        machine: Option<String>,
        /// Let a session of this machine set your clipboard (OSC 52).
        #[arg(long)]
        allow_clipboard: bool,
    },
    /// Git worktrees of the workspace.
    #[command(subcommand)]
    Worktree(WorktreeCmd),
    /// The files of the workspace folder, here or on another machine.
    #[command(subcommand)]
    Files(FilesCmd),
    /// Every agent you can send mail to.
    Agents,
    /// Send mail to an agent or a person.
    Send(SendArgs),
    /// Read your unread mail (and mark it read).
    Check(CheckArgs),
    /// Reply to a mail.
    Reply(ReplyArgs),
    /// Give, list, show and finish tasks.
    #[command(subcommand)]
    Task(TaskCmd),
    /// The guides built into this executable.
    #[command(subcommand)]
    Skills(SkillsCmd),
    /// The hook entry of the agents (used by the smurg plugin; `--agent codex|antigravity` for those).
    Hook {
        /// The hook event, or `wait` (the background hook that wakes a registered session).
        event: String,
    },
    /// The smurg plugin for the agents you start yourself: Claude Code, Codex, Antigravity (`smurg
    /// setup` installs it).
    #[command(subcommand)]
    Plugin(PluginCmd),
    /// Take smurg off this computer: stop the daemon, remove the plugin from each agent (Claude Code,
    /// Codex, Antigravity), delete the state folder and this command. Without `--yes` it only says
    /// what it would do.
    Uninstall {
        /// Do it (without this, nothing is changed).
        #[arg(long)]
        yes: bool,
        /// Keep the `smurg` command's file.
        #[arg(long)]
        keep_command: bool,
    },
    /// Replace this command with the newest release (checked against the release's SHA256SUMS), and
    /// start the daemon again with it when that ends no session.
    Update {
        /// Only say whether a newer release exists.
        #[arg(long)]
        check: bool,
    },
    /// Print the version.
    Version,
}

#[derive(Subcommand)]
enum WorkspaceCmd {
    /// Create a workspace in a folder.
    Create {
        /// The folder.
        folder: PathBuf,
        /// The name (the folder's name when left out).
        #[arg(long)]
        name: Option<String>,
    },
    /// The workspaces of this machine.
    List,
    /// Take a workspace off this computer. Its folder, the files in it, its git worktrees and the
    /// agents' own files stay as they are; smurg's state of it here goes (roster, grants, invites,
    /// inbox, mail, tasks). On a member's computer it leaves the workspace (the owner's computer is
    /// told to take it out of the roster; it can join again with a new invite). On the owner's
    /// computer the workspace ends for every member. Sessions smurg started in it end; agents that
    /// registered themselves keep running but leave it. A people command: an agent runs it only when
    /// its user asks in the conversation.
    Remove {
        /// The workspace: its id or its name. (Not called `workspace`: that is the global option.)
        #[arg(value_name = "WORKSPACE")]
        which: String,
        /// Do it. Without it the command only says what would happen.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum InviteCmd {
    /// The invites this machine keeps.
    List,
    /// Revoke an invite.
    Revoke {
        /// The invite id.
        id: smurg_proto::ids::InviteId,
    },
}

#[derive(Subcommand)]
enum MemberCmd {
    /// Remove a member and all their machines.
    Remove {
        /// The member (name or account id).
        member: String,
    },
}

#[derive(Subcommand)]
enum MachineCmd {
    /// Remove one machine.
    Remove {
        /// The machine (name or id).
        machine: String,
    },
    /// Forget a removed machine's key, so it may join again (with an invite, and your approval when
    /// its account is already a member).
    Forgive {
        /// The removed machine (its id or the name it had).
        machine: String,
    },
}

#[derive(Subcommand)]
enum ComputersCmd {
    /// Let a computer of your account use this one (its sessions, files and workspaces, as you can).
    Allow {
        /// The computer (name or id, from `smurg computers`).
        computer: String,
    },
    /// Keep a computer of your account out of this one.
    Block {
        /// The computer (name or id, from `smurg computers`).
        computer: String,
    },
    /// Take a computer that is gone off the list (not one that is online or blocked).
    Forget {
        /// The computer (name or id, from `smurg computers`).
        computer: String,
    },
}

#[derive(Subcommand)]
enum InboxCmd {
    /// Show one item whole (`smurg inbox` shortens long bodies and specs).
    Show {
        /// The item id (i_…).
        item: InboxItemId,
    },
    /// Answer an item: allow, always, deny (held mail and tasks, machine joins) or dismiss.
    Answer {
        /// The item id (i_…).
        item: InboxItemId,
        /// The answer.
        answer: AnswerArg,
    },
}

#[derive(Subcommand)]
enum SessionCmd {
    /// Start a session.
    Start {
        /// claude, codex, antigravity or shell; left out, this machine's default agent.
        #[arg(long)]
        kind: Option<KindArg>,
        /// The session name (claude-1, codex-1 … when left out).
        #[arg(long)]
        name: Option<String>,
        /// Run in this worktree instead of the workspace folder.
        #[arg(long)]
        worktree: Option<String>,
        /// The title (claude --name).
        #[arg(long)]
        title: Option<String>,
        /// A file with the first prompt.
        #[arg(long, value_name = "FILE")]
        prompt_file: Option<PathBuf>,
    },
    /// The sessions of this machine.
    List,
    /// End a session smurg started (for everyone who watches it), take an agent that registered
    /// itself off the list (it keeps running in its own terminal, but leaves the workspace), or remove
    /// an ended session from the list. Also on another computer of the workspace with the role agent
    /// there.
    Close {
        /// The session: its name or id on this computer, or <machine>/<session> on another one.
        session: String,
    },
    /// Inside a Claude Code, Codex or Antigravity you started yourself: make it an agent of the
    /// workspace.
    Register {
        /// The session name, the last part of its address (claude-1 … when left out).
        #[arg(long)]
        name: Option<String>,
        /// The title.
        #[arg(long)]
        title: Option<String>,
    },
    /// Inside a session: its address, workspace and status.
    Me,
    /// Inside an agent that registered itself: stop being an agent.
    Leave,
}

#[derive(Subcommand)]
enum PluginCmd {
    /// Install the plugin for your user in each agent whose command is found: Claude Code (`claude
    /// plugin install smurg@smurg`), Codex (`codex plugin add smurg@smurg`) and Antigravity (`agy
    /// plugin install`). `smurg setup` does it too.
    Install {
        /// Only this agent.
        #[arg(long, value_name = "claude|codex|antigravity")]
        agent: Option<AgentArg>,
    },
    /// Remove it again from each agent whose command is found.
    Uninstall {
        /// Only this agent.
        #[arg(long, value_name = "claude|codex|antigravity")]
        agent: Option<AgentArg>,
    },
    /// Print the plugin's folder. Claude Code (the default), for one session: claude --plugin-dir
    /// "$(smurg plugin path)". Codex: the marketplace folder (codex plugin marketplace add).
    /// Antigravity: the plugin folder (agy plugin install).
    Path {
        /// The agent whose folder to print.
        #[arg(long, value_name = "claude|codex|antigravity")]
        agent: Option<AgentArg>,
    },
}

#[derive(Subcommand)]
enum FilesCmd {
    /// List a folder (the workspace folder when no path is given).
    List {
        /// The folder, relative to the workspace folder (or the worktree).
        path: Option<String>,
        /// The whole tree under it.
        #[arg(long, short)]
        recursive: bool,
        #[command(flatten)]
        at: FilesAt,
    },
    /// Print a file.
    Read {
        /// The file, relative to the workspace folder (or the worktree).
        path: String,
        #[command(flatten)]
        at: FilesAt,
    },
}

#[derive(Args)]
struct FilesAt {
    /// The machine that has the files (its name or id); this machine when left out.
    #[arg(long, value_name = "MACHINE")]
    machine: Option<String>,
    /// A worktree instead of the workspace folder.
    #[arg(long, value_name = "NAME")]
    worktree: Option<String>,
}

#[derive(Subcommand)]
enum WorktreeCmd {
    /// Create a worktree (branch smurg/<name>).
    Create {
        /// The name.
        name: String,
    },
    /// The workspace folder and its worktrees.
    List,
    /// Remove a worktree (refused with uncommitted changes unless --force).
    Remove {
        /// The name.
        name: String,
        /// Remove even with uncommitted changes.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Args)]
struct SendArgs {
    /// The recipient: <machine>/<session>, a session id, or @<member name>.
    #[arg(long)]
    to: Address,
    /// status (no answer needed) or question.
    #[arg(long, default_value = "status")]
    kind: SendKind,
    /// The subject.
    #[arg(long, default_value = "")]
    subject: String,
    #[command(flatten)]
    body: BodyArgs,
    /// The task this mail is about.
    #[arg(long)]
    task: Option<TaskId>,
    /// Reuse the request id of an earlier try (the mail is then stored once).
    #[arg(long)]
    request_id: Option<String>,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct BodyArgs {
    /// The body text.
    #[arg(long)]
    body: Option<String>,
    /// A file with the body (`-` reads stdin).
    #[arg(long, value_name = "FILE")]
    body_file: Option<PathBuf>,
}

#[derive(Args)]
struct CheckArgs {
    /// Wait until mail arrives.
    #[arg(long)]
    wait: bool,
    /// The longest wait in seconds (default 300).
    #[arg(long, requires = "wait")]
    timeout: Option<u64>,
    /// Show unread mail without marking it read.
    #[arg(long)]
    peek: bool,
}

#[derive(Args)]
struct ReplyArgs {
    /// The mail to answer (m_…).
    #[arg(long)]
    id: MailId,
    #[command(flatten)]
    body: BodyArgs,
    /// Reuse the request id of an earlier try.
    #[arg(long)]
    request_id: Option<String>,
}

#[derive(Subcommand)]
enum TaskCmd {
    /// Give a task to a machine (a new claude session there) or to a running agent.
    Start {
        /// A machine name (a new agent there), or an agent's address <machine>/<session> (that running
        /// agent gets the task).
        #[arg(long)]
        to: Address,
        #[command(flatten)]
        spec: SpecArgs,
        /// A short title.
        #[arg(long)]
        title: Option<String>,
        /// current (the workspace folder; the default) or new:<name> (a new worktree). Only for a task
        /// to a machine: a running agent works where it is.
        #[arg(long)]
        worktree: Option<WorktreeSpec>,
        /// Reuse the request id of an earlier try.
        #[arg(long)]
        request_id: Option<String>,
    },
    /// The tasks you gave or work on.
    List,
    /// One task.
    Show {
        /// The task id (t_…).
        id: TaskId,
    },
    /// Finish the task you work on.
    Done {
        /// The task id.
        #[arg(long)]
        id: TaskId,
        /// succeeded or failed (failed: you could not do it).
        #[arg(long)]
        outcome: OutcomeArg,
        #[command(flatten)]
        body: BodyArgs,
    },
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct SpecArgs {
    /// The task text.
    #[arg(long)]
    spec: Option<String>,
    /// A file with the task text (`-` reads stdin).
    #[arg(long, value_name = "FILE")]
    spec_file: Option<PathBuf>,
}

#[derive(Subcommand)]
enum SkillsCmd {
    /// Print a guide.
    Get {
        /// The guide name (smurg).
        name: String,
        /// Print one reference of the guide instead.
        #[arg(long, value_name = "FILE")]
        reference: Option<String>,
    },
    /// The guides.
    List,
}

#[derive(Clone, Copy, ValueEnum)]
enum RoleArg {
    Viewer,
    Editor,
    Agent,
}

#[derive(Clone, Copy, ValueEnum)]
enum MailArg {
    Ask,
    Allow,
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum OwnArg {
    Allow,
    Ask,
    Off,
}

/// `smurg computers --json`.
#[derive(serde::Serialize)]
struct ComputersReport {
    own_computers: OwnPolicy,
    online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    computers: Vec<ComputerView>,
}

/// The computer a name or an id means, among the ones this computer has met.
fn find_computer(list: &[ComputerView], word: &str) -> Result<smurg_proto::ids::MachineId, CliError> {
    if let Some(c) = list.iter().find(|c| c.machine_id.to_string() == word) {
        return Ok(c.machine_id);
    }
    let named: Vec<&ComputerView> = list.iter().filter(|c| c.name == word).collect();
    match named.as_slice() {
        [one] => Ok(one.machine_id),
        [] => Err(CliError::new(
            ErrorCode::NotFound,
            format!(
                "this computer has not met a computer {word:?} of your account (smurg computers lists them; one shows up once it is logged in to the same account and online)"
            ),
        )),
        many => Err(CliError::new(
            ErrorCode::Conflict,
            format!(
                "{} computers are named {word:?}: give the id ({})",
                many.len(),
                many.iter()
                    .map(|c| c.machine_id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

impl RoleArg {
    fn role(self) -> Role {
        match self {
            RoleArg::Viewer => Role::Viewer,
            RoleArg::Editor => Role::Editor,
            RoleArg::Agent => Role::Agent,
        }
    }
}

impl MailArg {
    fn policy(self) -> MailPolicy {
        match self {
            MailArg::Ask => MailPolicy::Ask,
            MailArg::Allow => MailPolicy::Allow,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum AnswerArg {
    Allow,
    Always,
    Deny,
    Dismiss,
}

#[derive(Clone, Copy, ValueEnum)]
enum KindArg {
    Claude,
    Codex,
    Antigravity,
    Shell,
}

#[derive(Clone, Copy, ValueEnum)]
enum AgentArg {
    Claude,
    Codex,
    Antigravity,
}

impl AgentArg {
    fn kind(self) -> AgentKind {
        match self {
            AgentArg::Claude => AgentKind::Claude,
            AgentArg::Codex => AgentKind::Codex,
            AgentArg::Antigravity => AgentKind::Antigravity,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum DefaultAgentArg {
    Claude,
    Codex,
    Antigravity,
    Auto,
}

impl DefaultAgentArg {
    fn kind(self) -> Option<AgentKind> {
        match self {
            DefaultAgentArg::Claude => Some(AgentKind::Claude),
            DefaultAgentArg::Codex => Some(AgentKind::Codex),
            DefaultAgentArg::Antigravity => Some(AgentKind::Antigravity),
            DefaultAgentArg::Auto => None,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum SendKind {
    Status,
    Question,
}

#[derive(Clone, Copy, ValueEnum)]
enum OutcomeArg {
    Succeeded,
    Failed,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // The hook fast path: before any argument parsing.
    if args.get(1).map(String::as_str) == Some("hook") {
        std::process::exit(hook::run(args.get(2..).unwrap_or_default()));
    }
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            std::process::exit(code);
        }
    };
    let json = cli.json;
    match run(cli) {
        Ok(()) => {}
        Err(e) => {
            use std::io::Write as _;
            // The message may carry text from another machine: one safe line.
            let _ = writeln!(
                std::io::stderr(),
                "error: {}: {}",
                e.code,
                sanitize::show_line(&e.message)
            );
            let _ = json;
            std::process::exit(e.exit_code());
        }
    }
}

/// The text of `--<what>` or `--<what>-file` (`-` reads stdin), at most `max` bytes. Inside a session
/// a file is read only from the working directory, the temporary directory or `$CLAUDE_CODE_TMPDIR`
/// ([`inside::read_text_file`]).
fn read_text(
    inline: Option<String>,
    file: Option<PathBuf>,
    what: &str,
    max: usize,
) -> Result<String, CliError> {
    match (inline, file) {
        (Some(t), _) => Ok(t),
        (None, Some(f)) if f.as_os_str() == "-" => inside::read_limited(std::io::stdin(), what, max),
        (None, Some(f)) => inside::read_text_file(&f, what, max),
        (None, None) => Err(CliError::new(
            ErrorCode::BadRequest,
            format!("give --{what} or --{what}-file"),
        )),
    }
}

fn print_json<T: Serialize>(v: &T) -> Result<(), CliError> {
    let s = serde_json::to_string_pretty(v).map_err(|e| CliError::new(ErrorCode::Encode, e.to_string()))?;
    say!("{s}");
    Ok(())
}

fn need_session(what: &str) -> Result<(), CliError> {
    if client::session_env().is_some() {
        return Ok(());
    }
    let message = if let Some(a) = client::current_agent() {
        format!(
            "`smurg {what}` is for an agent, and this {} is not one yet: run `smurg setup` (it registers it)",
            a.kind.label()
        )
    } else {
        format!(
            "`smurg {what}` runs inside a session smurg started, or inside a Claude Code, Codex or Antigravity that registered itself (`smurg session register`)"
        )
    };
    Err(CliError::new(ErrorCode::BadRequest, message))
}

/// `smurg session register`.
fn session_register(
    ws: Option<WorkspaceId>,
    name: Option<String>,
    title: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    if client::started_session().is_some() {
        return Err(CliError::new(
            ErrorCode::Conflict,
            "smurg started this session: it is an agent already",
        ));
    }
    let Some(agent) = client::current_agent() else {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            "`smurg session register` is run by an agent about itself (CLAUDE_PID, CODEX_THREAD_ID or ANTIGRAVITY_CONVERSATION_ID is not set here, or its process was not found): ask the Claude Code, Codex or Antigravity you want in the workspace to run it",
        ));
    };
    let label = agent.kind.label();
    // Registered already: ask as that session.
    if let Some(link) = client::registered_session()
        && let Ok(mut c) = Client::connect_with(Auth::Session {
            session: link.session,
            token: link.token,
        })
        && let Ok(me) = c.call(SessionMeParams {})
    {
        if name.as_ref().is_some_and(|n| n != &me.session.name) || ws.is_some_and(|w| w != me.workspace) {
            return Err(CliError::new(
                ErrorCode::Conflict,
                format!(
                    "this {label} is registered already as {}: run `smurg session leave` first",
                    render::l(&me.address)
                ),
            ));
        }
        if json {
            return print_json(&SessionRegisterResult {
                session: me.session,
                workspace: me.workspace,
                address: me.address,
                created: false,
            });
        }
        say!("already registered as {}", render::l(&me.address));
        return Ok(());
    }
    let cwd = std::env::current_dir()?;
    let mut c = Client::connect_with(client::owner_auth()?)?;
    if agent.kind != AgentKind::Claude {
        // An older daemon would take it for a Claude Code.
        c.require_api(API_AGENTS)?;
    }
    let r = c.call(SessionRegisterParams {
        workspace: ws,
        cwd: cwd.to_string_lossy().into_owned(),
        name,
        title,
        claude_pid: agent.pid,
        agent: agent.kind.wire(),
        agent_session: agent.session,
        auto: false,
    })?;
    if json {
        return print_json(&r);
    }
    say!(
        "registered as {} (workspace {})",
        render::l(&r.address),
        r.workspace
    );
    say!("You are an agent of this workspace now, until this {label} ends or you run `smurg session leave`.");
    say!("Run `smurg skills get smurg` for the commands if you have not read it in this conversation.");
    Ok(())
}

/// `smurg plugin …`: the plugin for the agents a person starts themselves (Claude Code, Codex,
/// Antigravity).
fn plugin_cmd(cmd: PluginCmd, json: bool) -> Result<(), CliError> {
    // The standing check of the people commands (section 3 rule 5): a session that works for another
    // member may not change the plugin. `path` only reads. When the daemon runs, one owner-token round
    // trip follows also without a session, so that the daemon's process check refuses a process of a
    // `member` session that dropped its session variables (no daemon op guards these commands).
    if !matches!(cmd, PluginCmd::Path { .. }) {
        let checked = Client::connect().and_then(|mut c| {
            c.require_owner_standing(match cmd {
                PluginCmd::Install { .. } => "plugin install",
                _ => "plugin uninstall",
            })?;
            match c.call(StatusParams {}) {
                Ok(_) => Ok(()),
                // A daemon of an older smurg refuses a registered Claude Code the owner token and
                // cannot judge the standing: nothing to check there.
                Err(e) if c.refused_by_older(&e)? => Ok(()),
                Err(e) => Err(e),
            }
        });
        match checked {
            Ok(()) => {}
            Err(e) if e.code == ErrorCode::DaemonNotRunning => {}
            Err(e) => return Err(e),
        }
    }
    // Inside a session the state directory is the one of the daemon the session belongs to.
    let paths = smurg_daemon::StatePaths::new(client::daemon_state_dir()?);
    match cmd {
        PluginCmd::Path { agent } => {
            let agent = agent.map_or(AgentKind::Claude, AgentArg::kind);
            let exe = std::env::current_exe()?;
            smurg_daemon::util::private_dir(&paths.root)?;
            smurg_daemon::plugin::write_for(&paths, agent, &exe.to_string_lossy(), SKILL_STUB)?;
            let dir = match agent {
                AgentKind::Claude => paths.marketplace_plugin(),
                other => paths.agent_install_dir(other),
            };
            if json {
                print_json(&serde_json::json!({ "path": dir }))
            } else {
                say!("{}", dir.display());
                Ok(())
            }
        }
        PluginCmd::Install { agent } => {
            let agents = plugin_targets(agent)?;
            let mut out = serde_json::Map::new();
            let mut list = Vec::new();
            let mut failed: Option<CliError> = None;
            for a in &agents {
                match setup::install_agent(a.agent, &a.command) {
                    Ok(r) => {
                        if a.agent == AgentKind::Claude {
                            out.insert("installed".into(), r.plugin.clone().into());
                            out.insert("marketplace".into(), serde_json::json!(r.marketplace));
                        }
                        list.push(serde_json::json!({
                            "agent": a.agent,
                            "installed": true,
                            "plugin": r.plugin,
                            "folder": r.marketplace,
                        }));
                        if json {
                            continue;
                        }
                        for line in &r.lines {
                            say!("  {}: {line}", a.agent.command());
                        }
                        say!(
                            "installed {} for {} (from {})",
                            r.plugin,
                            a.agent.label(),
                            r.marketplace.display()
                        );
                        match a.agent {
                            AgentKind::Claude => {
                                say!(
                                    "A Claude Code opened in a workspace folder becomes an agent by itself once the plugin is loaded"
                                );
                                say!(
                                    "(/reload-plugins or a new Claude Code); `smurg setup` registers the one that runs it."
                                );
                            }
                            AgentKind::Codex => {
                                say!(
                                    "A Codex that is open loads it at its next start. {}.",
                                    setup::CODEX_TRUST
                                );
                            }
                            AgentKind::Antigravity => {
                                say!("An Antigravity that is open loads it at its next start.");
                            }
                        }
                    }
                    Err(e) => {
                        list.push(serde_json::json!({
                            "agent": a.agent,
                            "installed": false,
                            "error": e.message,
                        }));
                        failed.get_or_insert(CliError::new(
                            e.code,
                            format!("{}: {}", a.agent.label(), e.message),
                        ));
                    }
                }
            }
            if json {
                out.insert("agents".into(), list.into());
                print_json(&serde_json::Value::Object(out))?;
            }
            failed.map_or(Ok(()), Err)
        }
        PluginCmd::Uninstall { agent } => {
            let agents = plugin_targets(agent)?;
            let mut out = serde_json::Map::new();
            let mut list = Vec::new();
            for a in &agents {
                // The same way as the install: agents' own variables removed, stdin closed, at most
                // 20 s per call.
                let r = setup::uninstall_agent(a.agent, &a.command).map_err(|e| {
                    CliError::new(
                        ErrorCode::NotFound,
                        format!(
                            "{e}. Install it, or set {} to its full path",
                            smurg_daemon::Config::agent_bin_var(a.agent)
                        ),
                    )
                })?;
                let plugin = setup::plugin_name(a.agent);
                let removed = r.ok.first().copied().unwrap_or(false);
                let market = r.ok.get(1).copied();
                if a.agent == AgentKind::Claude {
                    out.insert("uninstalled".into(), removed.into());
                    out.insert("marketplace_removed".into(), market.unwrap_or(false).into());
                }
                let mut one = serde_json::json!({ "agent": a.agent, "uninstalled": removed });
                if let Some(m) = market {
                    one["marketplace_removed"] = m.into();
                }
                list.push(one);
                if !json {
                    for line in &r.lines {
                        say!("  {}: {line}", a.agent.command());
                    }
                    say!("removed {plugin} from {}", a.agent.label());
                }
            }
            if json {
                out.insert("agents".into(), list.into());
                return print_json(&serde_json::Value::Object(out));
            }
            Ok(())
        }
    }
}

/// The agents `smurg plugin install|uninstall` works on: the one of `--agent` (its command must be
/// found), else each whose command is found (at least one).
fn plugin_targets(agent: Option<AgentArg>) -> Result<Vec<setup::FoundAgent>, CliError> {
    match agent.map(AgentArg::kind) {
        Some(a) => {
            let command = setup::agent_command(a);
            match setup::find_command(&command) {
                Some(path) => Ok(vec![setup::FoundAgent {
                    agent: a,
                    command,
                    path,
                }]),
                None => Err(CliError::new(
                    ErrorCode::NotFound,
                    format!(
                        "the command `{command}` is not found: install {}, or set {} to its full path",
                        a.label(),
                        smurg_daemon::Config::agent_bin_var(a)
                    ),
                )),
            }
        }
        None => {
            let found = setup::found_agents();
            if found.is_empty() {
                return Err(CliError::new(ErrorCode::NotFound, setup::NO_AGENT));
            }
            Ok(found)
        }
    }
}

/// Adds the retry hint to an error whose outcome is unknown.
fn with_retry_hint(e: CliError, rid: &str) -> CliError {
    if matches!(e.code, ErrorCode::Timeout | ErrorCode::Internal) {
        CliError::new(
            e.code,
            format!(
                "{} (it may have been done: to retry, run the same command with --request-id {rid})",
                e.message
            ),
        )
    } else {
        e
    }
}

/// `smurg session close <SESSION>`: a session of this machine by name or id, or `<machine>/<session>`
/// (the address `smurg agents` shows) on another machine of the workspace.
fn session_close(ws: Option<WorkspaceId>, who: &str, json: bool) -> Result<(), CliError> {
    let mut c = Client::connect()?;
    let (machine, name) = match who.split_once('/') {
        Some((m, s)) => {
            let (id, this) = find_machine_here(&mut c, ws, m)?;
            ((!this).then_some(id), s)
        }
        None => (None, who),
    };
    if machine.is_some() {
        c.require_api(smurg_proto::local::API_REMOVE)?;
    }
    let (id, shown) = find_any_session_on(&mut c, ws, machine, name)?;
    let r = c.call(SessionCloseParams {
        workspace: ws,
        machine,
        session: id,
    })?;
    if json {
        return print_json(&r);
    }
    let shown = render::l(&shown);
    match r.outcome {
        Some(CloseOutcome::Ended) => say!("ended {shown} ({id}) for everyone who watches it"),
        Some(CloseOutcome::Left) => {
            say!("{shown} ({id}) is no agent of the workspace any more; it keeps running in its own terminal")
        }
        Some(CloseOutcome::Removed) => say!("removed the ended session {shown} ({id}) from the list"),
        None => say!("closing {id}"),
    }
    Ok(())
}

/// A session by name or id among a machine's sessions, also an ended one (a running one of that name
/// first, else the newest ended one): its id and its name.
fn find_any_session_on(
    c: &mut Client,
    ws: Option<WorkspaceId>,
    machine: Option<smurg_proto::ids::MachineId>,
    who: &str,
) -> Result<(SessionId, String), CliError> {
    if let Ok(id) = who.parse::<SessionId>() {
        return Ok((id, who.to_string()));
    }
    let list = c.call(SessionListParams {
        workspace: ws,
        machine,
    })?;
    let named = || list.sessions.iter().filter(|s| s.name == who);
    let found = named()
        .find(|s| s.status != smurg_proto::types::SessionStatus::Exited)
        .or_else(|| named().max_by_key(|s| s.created_at));
    match found {
        Some(s) => Ok((s.id, s.name.clone())),
        None => Err(CliError::new(
            ErrorCode::NotFound,
            format!(
                "no session named {:?} on {}",
                sanitize::show_line(who),
                if machine.is_some() {
                    "that machine"
                } else {
                    "this machine"
                }
            ),
        )),
    }
}

/// `smurg workspace remove <ID or NAME> [--yes]`. Without `--yes` it says what would happen and
/// changes nothing.
fn workspace_remove(which: &str, yes: bool, json: bool) -> Result<(), CliError> {
    let mut c = Client::connect()?;
    c.require_api(smurg_proto::local::API_REMOVE)?;
    let list = c.call(WorkspaceListParams {})?.workspaces;
    let w = match list.iter().find(|w| w.id.to_string() == which) {
        Some(w) => w.clone(),
        None => {
            let named: Vec<&WorkspaceInfo> = list.iter().filter(|w| w.name == which).collect();
            match named.as_slice() {
                [w] => (*w).clone(),
                [] => {
                    return Err(CliError::new(
                        ErrorCode::NoWorkspace,
                        format!(
                            "no workspace {:?} on this computer (smurg workspace list shows them)",
                            sanitize::show_line(which)
                        ),
                    ));
                }
                _ => {
                    return Err(CliError::new(
                        ErrorCode::BadRequest,
                        format!(
                            "several workspaces are named {:?}: give its id (smurg workspace list)",
                            sanitize::show_line(which)
                        ),
                    ));
                }
            }
        }
    };
    if !yes {
        let plan = removal_plan(&mut c, &w);
        if json {
            return print_json(&serde_json::json!({
                "workspace": w.id,
                "removed": false,
                "plan": plan,
                "command": format!("smurg workspace remove {} --yes", w.id),
            }));
        }
        for line in &plan {
            say!("{line}");
        }
        say!(
            "nothing was changed. To do it: smurg workspace remove {} --yes",
            w.id
        );
        return Err(CliError::new(
            ErrorCode::BadRequest,
            "not removed: add --yes to remove it",
        ));
    }
    let r = c.call(WorkspaceRemoveParams {
        workspace: w.id,
        force: true,
    })?;
    if json {
        return print_json(&r);
    }
    say!(
        "removed the workspace {} ({}) from this computer; its folder {} was left as it is",
        render::l(&r.name),
        r.workspace,
        render::l(&r.folder)
    );
    match r.roster {
        RosterOutcome::Left => say!(
            "the owner's computer took this computer out of the roster; it can join again with a new invite"
        ),
        RosterOutcome::OwnerNotTold => say!(
            "the owner's computer could not be told (offline, or an older smurg): its roster still lists this computer. The owner can take it out with: smurg machine remove {}",
            r.machine
        ),
        RosterOutcome::Ended => say!(
            "the workspace ended for every member: {} other computer(s) were told, {} were offline and still show it until their person removes it",
            r.told,
            r.not_told
        ),
        RosterOutcome::WasOut | RosterOutcome::Damaged => {}
    }
    if !r.ended_sessions.is_empty() {
        say!("ended: {}", render::l(&r.ended_sessions.join(", ")));
    }
    if !r.left_sessions.is_empty() {
        say!(
            "no longer agents of it (they keep running in their terminals): {}",
            render::l(&r.left_sessions.join(", "))
        );
    }
    Ok(())
}

/// What `workspace remove` would do, in lines for a person.
fn removal_plan(c: &mut Client, w: &WorkspaceInfo) -> Vec<String> {
    let mut plan = vec![format!(
        "this would remove the workspace {} ({}) from this computer.",
        render::l(&w.name),
        w.id
    )];
    plan.push(format!(
        "kept: the folder {}, the files in it, its git worktrees and the agents' own files.",
        render::l(&w.folder)
    ));
    plan.push(
        "deleted: smurg's state of it on this computer (roster, grants, invites, inbox, mail, tasks)."
            .to_string(),
    );
    if w.damaged.is_some() {
        plan.push("the workspace is damaged: only its folder of state goes.".to_string());
        return plan;
    }
    match w.gone {
        Some(_) => plan.push("this computer is no longer part of it: nobody else is told.".into()),
        None if w.owner => plan.push(format!(
            "this computer holds the workspace key: the workspace ends for all {} member(s). Nobody can invite or be added any more; their computers keep their folders and are told it ended.",
            w.members.unwrap_or(1)
        )),
        None => plan.push(
            "this computer leaves the workspace: the owner's computer is asked to take it out of the roster. It can join again later with a new invite."
                .into(),
        ),
    }
    if let Ok(list) = c.call(SessionListParams {
        workspace: Some(w.id),
        machine: None,
    }) {
        let live = |ext: bool| -> Vec<String> {
            list.sessions
                .iter()
                .filter(|s| s.status != smurg_proto::types::SessionStatus::Exited && s.external == ext)
                .map(|s| render::l(&s.name))
                .collect()
        };
        let (started, registered) = (live(false), live(true));
        if !started.is_empty() {
            plan.push(format!(
                "these sessions smurg started end: {}.",
                started.join(", ")
            ));
        }
        if !registered.is_empty() {
            plan.push(format!(
                "these agents keep running in their terminals but leave the workspace: {}.",
                registered.join(", ")
            ));
        }
    }
    plan
}

/// Finds a session by name or id among a machine's sessions (`None`: this machine).
fn find_session_on(
    c: &mut Client,
    ws: Option<WorkspaceId>,
    machine: Option<smurg_proto::ids::MachineId>,
    who: &str,
) -> Result<SessionId, CliError> {
    if let Ok(id) = who.parse::<SessionId>() {
        return Ok(id);
    }
    let list = c.call(SessionListParams {
        workspace: ws,
        machine,
    })?;
    let mut live = list
        .sessions
        .iter()
        .filter(|s| s.name == who && s.status != smurg_proto::types::SessionStatus::Exited);
    match live.next() {
        Some(s) => Ok(s.id),
        None => Err(CliError::new(
            ErrorCode::NotFound,
            format!(
                "no running session named {:?} on {}",
                sanitize::show_line(who),
                if machine.is_some() {
                    "that machine"
                } else {
                    "this machine"
                }
            ),
        )),
    }
}

fn run(cli: Cli) -> Result<(), CliError> {
    let json = cli.json;
    // Inside a session, the people commands act on its workspace unless `--workspace` names another.
    let explicit_ws = cli.workspace;
    let ws = explicit_ws.or_else(client::own_workspace);
    match cli.cmd {
        Cmd::Hook { event } => {
            // Reached only when `hook` is not the first argument (for example after --json).
            std::process::exit(hook::run(&[event]));
        }
        Cmd::Version => {
            if json {
                print_json(&serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol": smurg_proto::PROTOCOL,
                }))?;
            } else {
                say!(
                    "smurg {} (protocol {})",
                    env!("CARGO_PKG_VERSION"),
                    smurg_proto::PROTOCOL
                );
            }
            Ok(())
        }
        Cmd::Skills(cmd) => skills::run(cmd_skills(cmd), json),
        Cmd::Setup { wait, name } => setup::run(setup::SetupArgs {
            wait,
            workspace: explicit_ws,
            name,
            json,
        }),
        Cmd::Daemon {
            background: true,
            ui_bridge,
            ..
        } => daemon_background(ui_bridge, json),
        Cmd::Daemon {
            detached_child,
            ui_bridge,
            ..
        } => run_daemon(ui_bridge, detached_child),
        Cmd::Status => {
            let mut c = Client::connect()?;
            let r = c.call(StatusParams {})?;
            if json {
                return print_json(&r);
            }
            say!("smurg {} running (pid {})", r.version, r.pid);
            say!("machine: {} ({})", render::l(&r.machine_name), r.machine_id);
            match &r.account {
                Some(a) => say!(
                    "account: {} <{}> at {}",
                    render::l(&a.name),
                    render::l(&a.email),
                    render::l(&a.relay)
                ),
                None => say!("account: not logged in (local account)"),
            }
            render::status_lines(&r);
            // While a join waits, the hint to create a workspace is not the next step.
            if !(r.workspaces.is_empty() && r.joins.iter().any(|j| j.waiting)) {
                render::workspaces(&r.workspaces);
            }
            plan::in_status(&mut c, &r);
            Ok(())
        }
        Cmd::Stop => {
            match Client::connect()?.call(StopParams {}) {
                Ok(_) => {}
                // A daemon that ends may close the connection before its answer is out: it took
                // the request, and it is stopping.
                Err(e) if e.code == ErrorCode::Unavailable => {}
                Err(e) => return Err(e),
            }
            if !json {
                say!("the daemon is stopping");
            } else {
                print_json(&Empty {})?;
            }
            Ok(())
        }
        Cmd::Login {
            relay, no_wait: true, ..
        } => {
            let mut c = Client::connect()?;
            c.require_api(API_SETTINGS)?;
            let s = c.call(LoginStartParams { relay })?;
            if json {
                return print_json(&s);
            }
            say!(
                "Open {} and confirm the code {}",
                render::l(&s.verification_uri),
                render::l(&s.user_code)
            );
            say!("the daemon finishes the login when you confirm it; smurg status shows it");
            Ok(())
        }
        Cmd::Login { wait: Some(secs), .. } => {
            let mut c = Client::connect()?;
            c.require_api(API_SETTINGS)?;
            let r = c.call_id(
                RequestId::Str(new_request_id()),
                LoginWaitParams {
                    timeout_secs: Some(secs),
                },
                Duration::from_secs(secs + 30),
            );
            match r {
                Ok(r) => {
                    if json {
                        return print_json(&r);
                    }
                    say!(
                        "logged in as {} <{}> at {}",
                        render::l(&r.account.name),
                        render::l(&r.account.email),
                        render::l(&r.account.relay)
                    );
                    Ok(())
                }
                // The wait ended, or the code expired (`timeout` too): `status` tells them apart.
                Err(e) if e.code == ErrorCode::Timeout => {
                    let st = c.call(StatusParams {})?;
                    let said = render::login_wait_ended(&st, &e.message)
                        .map_err(|m| CliError::new(ErrorCode::Timeout, m))?;
                    if json {
                        return match (&st.login, &st.account) {
                            (None, Some(a)) => print_json(&LoginResult { account: a.clone() }),
                            _ => print_json(&serde_json::json!({ "waiting": st.login })),
                        };
                    }
                    say!("{said}");
                    Ok(())
                }
                // No login in progress: one that failed or expired says why, and how to get a new
                // code (not the op's own words).
                Err(e) if e.code == ErrorCode::BadRequest => {
                    let st = c.call(StatusParams {})?;
                    let said = render::login_wait_ended(&st, "no login in progress")
                        .map_err(|m| CliError::new(ErrorCode::BadRequest, m))?;
                    if json {
                        return match (&st.login, &st.account) {
                            (None, Some(a)) => print_json(&LoginResult { account: a.clone() }),
                            _ => print_json(&serde_json::json!({ "waiting": st.login })),
                        };
                    }
                    say!("{said}");
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
        Cmd::Login {
            relay,
            dev_name,
            dev_email,
            ..
        } => {
            let mut c = Client::connect()?;
            let r = match (dev_name, dev_email) {
                (Some(name), Some(email)) => c.call_id(
                    RequestId::Str(new_request_id()),
                    LoginDevParams { relay, name, email },
                    Duration::from_secs(60),
                )?,
                _ => {
                    let s = c.call(LoginStartParams { relay })?;
                    if json {
                        print_json(&s)?;
                    } else {
                        say!(
                            "Open {} and confirm the code {}",
                            render::l(&s.verification_uri),
                            render::l(&s.user_code)
                        );
                        say!("Waiting for the login…");
                    }
                    c.call_id(
                        RequestId::Str(new_request_id()),
                        LoginWaitParams {
                            timeout_secs: Some(s.expires_in),
                        },
                        Duration::from_secs(s.expires_in + 30),
                    )?
                }
            };
            if json {
                return print_json(&r);
            }
            say!(
                "logged in as {} <{}> at {}",
                render::l(&r.account.name),
                render::l(&r.account.email),
                render::l(&r.account.relay)
            );
            Ok(())
        }
        Cmd::Logout => {
            Client::connect()?.call(LogoutParams {})?;
            if json {
                print_json(&Empty {})
            } else {
                say!("logged out");
                Ok(())
            }
        }
        Cmd::Workspace(WorkspaceCmd::Create { folder, name }) => {
            let folder = std::path::absolute(&folder)?;
            let r = Client::connect()?.call(WorkspaceCreateParams {
                folder: folder.to_string_lossy().into_owned(),
                name,
            })?;
            if json {
                return print_json(&r);
            }
            say!(
                "created workspace {} ({}) in {}",
                render::l(&r.workspace.name),
                r.workspace.id,
                render::l(&r.workspace.folder)
            );
            Ok(())
        }
        Cmd::Workspace(WorkspaceCmd::Remove { which, yes }) => workspace_remove(&which, yes, json),
        Cmd::Workspace(WorkspaceCmd::List) => {
            let r = Client::connect()?.call(WorkspaceListParams {})?;
            if json {
                return print_json(&r);
            }
            render::workspaces(&r.workspaces);
            Ok(())
        }
        Cmd::Invite {
            cmd: Some(InviteCmd::List),
            ..
        } => {
            let r = Client::connect()?.call(InviteListParams { workspace: ws })?;
            if json {
                return print_json(&r);
            }
            render::invites(&r.invites);
            Ok(())
        }
        Cmd::Invite {
            cmd: Some(InviteCmd::Revoke { id }),
            ..
        } => {
            Client::connect()?.call(InviteRevokeParams {
                workspace: ws,
                invite_id: id,
            })?;
            if json {
                print_json(&Empty {})
            } else {
                say!("revoked {id}");
                Ok(())
            }
        }
        Cmd::Invite {
            cmd: None,
            uses,
            days,
        } => {
            let mut c = Client::connect()?;
            let r = c.call(InviteCreateParams {
                workspace: ws,
                uses,
                days,
            })?;
            if json {
                return print_json(&r);
            }
            say!("{}", render::l(&r.link));
            plan::before_invite(&mut c);
            Ok(())
        }
        Cmd::Code { new, off } => {
            let mut c = Client::connect()?;
            let r = if off {
                c.call(CodeOffParams { workspace: ws })?
            } else if new {
                c.call(CodeNewParams { workspace: ws })?
            } else {
                let r = c.call(CodeGetParams { workspace: ws })?;
                match r.code {
                    Some(_) => r,
                    None => c.call(CodeNewParams { workspace: ws })?,
                }
            };
            if json {
                return print_json(&r);
            }
            match (&r.code, &r.page) {
                (Some(code), Some(page)) => {
                    say!("{}", render::l(code));
                    say!(
                        "log in at {} and type it; smurg asks you about each new person (smurg inbox)",
                        render::l(page)
                    );
                }
                (Some(code), None) => {
                    say!("{}", render::l(code));
                    say!(
                        "smurg join {} <folder>; smurg asks you about each new person (smurg inbox)",
                        render::l(code)
                    );
                }
                (None, _) => say!("the workspace has no code now"),
            }
            if r.code.is_some() {
                plan::before_invite(&mut c);
            }
            Ok(())
        }
        Cmd::Plan => plan::run(json),
        Cmd::Member(MemberCmd::Remove { member }) => {
            let mut c = Client::connect()?;
            let r = c.call(MemberRemoveParams {
                workspace: ws,
                member,
            })?;
            if json {
                return print_json(&r);
            }
            if let Some(n) = r.invites_revoked {
                say!("removed; {n} open invite(s) revoked with it");
            }
            render::members(&r, c.daemon_api()? >= API_SETTINGS);
            Ok(())
        }
        Cmd::Machine(MachineCmd::Remove { machine }) => {
            let mut c = Client::connect()?;
            let r = c.call(MachineRemoveParams {
                workspace: ws,
                machine,
            })?;
            if json {
                return print_json(&r);
            }
            render::members(&r, c.daemon_api()? >= API_SETTINGS);
            Ok(())
        }
        Cmd::Machine(MachineCmd::Forgive { machine }) => {
            let mut c = Client::connect()?;
            let r = c.call(MachineForgiveParams {
                workspace: ws,
                machine: machine.clone(),
            })?;
            if json {
                return print_json(&r);
            }
            say!(
                "forgave {}: it may join again with an invite",
                render::l(&machine)
            );
            render::members(&r, c.daemon_api()? >= API_SETTINGS);
            Ok(())
        }
        Cmd::Join {
            link,
            folder,
            machine_name,
        } => {
            let folder = std::path::absolute(&folder)?;
            let mut c = Client::connect()?;
            c.require_api(API_SETTINGS)?;
            let r = c.call(JoinStartParams {
                link,
                folder: folder.to_string_lossy().into_owned(),
                machine_name,
            })?;
            if json {
                return print_json(&r);
            }
            render::joined(&r);
            Ok(())
        }
        Cmd::Members => {
            let mut c = Client::connect()?;
            let r = c.call(MembersParams { workspace: ws })?;
            if json {
                return print_json(&r);
            }
            render::members(&r, c.daemon_api()? >= API_SETTINGS);
            Ok(())
        }
        Cmd::Grant {
            member,
            default,
            reset,
            role,
            mail,
        } => {
            let mut c = Client::connect()?;
            let role = role.map(RoleArg::role);
            let mail = mail.map(MailArg::policy);
            let Some(member) = member.filter(|_| !default) else {
                c.require_api(API_SETTINGS)?;
                let changes = role.is_some() || mail.is_some();
                let r = c.call(GrantDefaultParams { role, mail })?;
                if json {
                    return print_json(&r);
                }
                say!(
                    "members without a grant of their own {} role {} and mail {} on this machine (every workspace)",
                    if changes { "now have" } else { "have" },
                    render::role(r.grant.role),
                    render::policy(r.grant.mail)
                );
                return Ok(());
            };
            if reset {
                c.require_api(API_SETTINGS)?;
            }
            let r = c.call(GrantSetParams {
                workspace: ws,
                member,
                role,
                mail,
                reset,
            })?;
            if json {
                return print_json(&r);
            }
            if reset {
                say!(
                    "{} follows this machine's default again (role {}, mail {})",
                    r.user_id,
                    render::role(r.grant.role),
                    render::policy(r.grant.mail)
                );
            } else {
                say!(
                    "{} now has role {} and mail {} on this machine",
                    r.user_id,
                    render::role(r.grant.role),
                    render::policy(r.grant.mail)
                );
            }
            Ok(())
        }
        Cmd::Settings {
            auto_register,
            approve_messages,
            share_conversations,
            own_computers,
            default_agent,
        } => {
            let mut c = Client::connect()?;
            // A daemon that does not know a setting would answer as if it had set it.
            c.require_api(if share_conversations.is_some() {
                API_SHARED
            } else if default_agent.is_some() {
                API_AGENTS
            } else if own_computers.is_some() {
                API_COMPUTERS
            } else {
                API_SETTINGS
            })?;
            let has_computers = c.daemon_api()? >= API_COMPUTERS;
            let has_agents = c.daemon_api()? >= API_AGENTS;
            let has_shared = c.daemon_api()? >= API_SHARED;
            let r = c.call(SettingsSetParams {
                auto_register: auto_register.map(|o| matches!(o, OnOff::On)),
                approve_messages: approve_messages.map(|o| matches!(o, OnOff::On)),
                share_conversations: share_conversations.map(|o| matches!(o, OnOff::On)),
                own_computers: own_computers.map(|o| match o {
                    OwnArg::Allow => OwnPolicy::Allow,
                    OwnArg::Ask => OwnPolicy::Ask,
                    OwnArg::Off => OwnPolicy::Off,
                }),
                default_agent: default_agent.and_then(DefaultAgentArg::kind),
                default_agent_auto: matches!(default_agent, Some(DefaultAgentArg::Auto)),
            })?;
            if json {
                return print_json(&r);
            }
            render::settings(&r, has_computers, has_agents, has_shared);
            Ok(())
        }
        Cmd::Computers { cmd } => {
            let mut c = Client::connect()?;
            c.require_api(API_COMPUTERS)?;
            let mut st = c.call(StatusParams {})?;
            let done = match cmd {
                None => None,
                Some(ComputersCmd::Allow { computer }) => {
                    let machine = find_computer(&st.computers, &computer)?;
                    st.computers = c.call(ComputerAllowParams { machine })?.computers;
                    Some((machine, true))
                }
                Some(ComputersCmd::Block { computer }) => {
                    let machine = find_computer(&st.computers, &computer)?;
                    st.computers = c.call(ComputerBlockParams { machine })?.computers;
                    Some((machine, false))
                }
                Some(ComputersCmd::Forget { computer }) => {
                    c.require_api(API_FORGET)?;
                    let machine = find_computer(&st.computers, &computer)?;
                    st.computers = c.call(ComputerForgetParams { machine })?.computers;
                    None
                }
            };
            if json {
                return print_json(&ComputersReport {
                    own_computers: st.own_computers,
                    online: st.computers_online,
                    error: st.computers_error,
                    computers: st.computers,
                });
            }
            if let Some((machine, allowed)) = done
                && let Some(v) = st.computers.iter().find(|v| v.machine_id == machine)
            {
                render::computer_decided(v, allowed, st.own_computers);
            }
            render::computers(&st);
            Ok(())
        }
        Cmd::Inbox { cmd: None } => {
            let r = Client::connect()?.call(InboxListParams { workspace: ws })?;
            if json {
                return print_json(&r);
            }
            render::inbox(&r.items);
            Ok(())
        }
        Cmd::Inbox {
            cmd: Some(InboxCmd::Show { item }),
        } => {
            let r = Client::connect()?.call(InboxShowParams { workspace: ws, item })?;
            if json {
                return print_json(&r);
            }
            render::inbox_item(&r.item);
            Ok(())
        }
        Cmd::Inbox {
            cmd: Some(InboxCmd::Answer { item, answer }),
        } => {
            let answer = match answer {
                AnswerArg::Allow => InboxAnswer::Allow,
                AnswerArg::Always => InboxAnswer::Always,
                AnswerArg::Deny => InboxAnswer::Deny,
                AnswerArg::Dismiss => InboxAnswer::Dismiss,
            };
            Client::connect()?.call(InboxAnswerParams {
                workspace: ws,
                item,
                answer,
            })?;
            if json {
                print_json(&Empty {})
            } else {
                say!("answered {item}");
                Ok(())
            }
        }
        Cmd::Session(SessionCmd::Start {
            kind,
            name,
            worktree,
            title,
            prompt_file,
        }) => {
            let prompt = match prompt_file {
                Some(f) => Some(read_text(
                    None,
                    Some(f),
                    "prompt",
                    smurg_proto::types::MAX_TASK_SPEC,
                )?),
                None => None,
            };
            let (cols, rows) = match attach::terminal_size() {
                Some((cols, rows)) => (Some(cols), Some(rows)),
                None => (None, None),
            };
            let (kind, agent) = match kind {
                // The daemon's default agent.
                None => (SessionKind::Claude, None),
                Some(KindArg::Shell) => (SessionKind::Shell, None),
                Some(KindArg::Claude) => (SessionKind::Claude, Some(AgentKind::Claude)),
                Some(KindArg::Codex) => (SessionKind::Claude, Some(AgentKind::Codex)),
                Some(KindArg::Antigravity) => (SessionKind::Claude, Some(AgentKind::Antigravity)),
            };
            let mut c = Client::connect()?;
            let agent = match agent {
                // Asked for by name, so that the machine's default agent is not started in its place.
                // An older daemon does not know the field and starts a Claude Code anyway.
                Some(AgentKind::Claude) => {
                    agent.filter(|_| c.daemon_api().is_ok_and(|api| api >= API_AGENTS))
                }
                Some(_) => {
                    // An older daemon would start a Claude Code.
                    c.require_api(API_AGENTS)?;
                    agent
                }
                None => None,
            };
            let r = c.call(SessionStartParams {
                workspace: ws,
                machine: None,
                kind,
                agent,
                name,
                worktree,
                title,
                prompt,
                cols,
                rows,
            })?;
            if json {
                return print_json(&r);
            }
            say!(
                "started {} ({}); watch it with: smurg attach {}",
                render::l(&r.session.name),
                r.session.id,
                render::l(&r.session.name)
            );
            Ok(())
        }
        Cmd::Session(SessionCmd::List) => {
            let r = Client::connect()?.call(SessionListParams {
                workspace: ws,
                machine: None,
            })?;
            if json {
                return print_json(&r);
            }
            render::sessions(&r.sessions);
            Ok(())
        }
        Cmd::Plugin(cmd) => plugin_cmd(cmd, json),
        Cmd::Uninstall { yes, keep_command } => uninstall::run(yes, keep_command, json),
        Cmd::Update { check } => update::run(check, json),
        Cmd::Session(SessionCmd::Register { name, title }) => {
            session_register(explicit_ws, name, title, json)
        }
        Cmd::Session(SessionCmd::Me) => {
            need_session("session me")?;
            let r = Client::connect()?.call(SessionMeParams {})?;
            if json {
                return print_json(&r);
            }
            say!("address: {}", render::l(&r.address));
            if !r.member.is_empty() {
                let email = if r.email.is_empty() {
                    String::new()
                } else {
                    format!(" <{}>", render::l(&r.email))
                };
                say!(
                    "your user: {}{email} (in this workspace; `smurg agents` marks their other agents with \"your user\")",
                    render::l(&r.member)
                );
            }
            say!("workspace: {}", r.workspace);
            say!("status: {}", render::status(r.session.status));
            say!("{}", render::people_commands(r.standing));
            if r.session.external {
                say!(
                    "started by: your user (registered; smurg has no terminal of it). hooks: {}",
                    if r.hooks {
                        "seen"
                    } else {
                        "not seen yet (without the smurg plugin's hooks you are not woken for mail)"
                    }
                );
            } else {
                say!("started by: smurg");
            }
            Ok(())
        }
        Cmd::Session(SessionCmd::Leave) => {
            need_session("session leave")?;
            Client::connect()?.call(SessionLeaveParams {})?;
            if json {
                return print_json(&Empty {});
            }
            let who = client::current_agent().map_or("agent", |a| a.kind.label());
            say!("left: this {who} is no longer an agent of the workspace");
            Ok(())
        }
        Cmd::Session(SessionCmd::Close { session }) => session_close(ws, &session, json),
        Cmd::Attach {
            session,
            machine,
            allow_clipboard,
        } => {
            let mut c = Client::connect()?;
            let machine = match machine {
                Some(m) => {
                    let (id, this) = find_machine_here(&mut c, ws, &m)?;
                    (!this).then_some(id)
                }
                None => None,
            };
            let id = find_session_on(&mut c, ws, machine, &session)?;
            attach::run(
                c,
                attach::Target {
                    session: id,
                    machine,
                    allow_clipboard: allow_clipboard && machine.is_none(),
                },
            )
        }
        Cmd::Worktree(WorktreeCmd::Create { name }) => {
            let r = Client::connect()?.call(WorktreeCreateParams {
                workspace: ws,
                machine: None,
                name,
            })?;
            if json {
                return print_json(&r);
            }
            say!(
                "created worktree {} on branch {}",
                render::l(&r.worktree.name),
                render::l(r.worktree.branch.as_deref().unwrap_or_default())
            );
            Ok(())
        }
        Cmd::Worktree(WorktreeCmd::List) => {
            let r = Client::connect()?.call(WorktreeListParams {
                workspace: ws,
                machine: None,
            })?;
            if json {
                return print_json(&r);
            }
            render::worktrees(&r.worktrees);
            Ok(())
        }
        Cmd::Worktree(WorktreeCmd::Remove { name, force }) => {
            Client::connect()?.call(WorktreeRemoveParams {
                workspace: ws,
                machine: None,
                name: name.clone(),
                force,
            })?;
            if json {
                print_json(&Empty {})
            } else {
                say!("removed worktree {}", render::l(&name));
                Ok(())
            }
        }
        Cmd::Files(cmd) => cmd_files(cmd, ws, json),
        Cmd::Agents => {
            let r = Client::connect()?.call(AgentsParams { workspace: ws })?;
            if json {
                return print_json(&r);
            }
            render::agents(&r.agents);
            Ok(())
        }
        Cmd::Send(a) => {
            need_session("send")?;
            let body = read_text(
                a.body.body,
                a.body.body_file,
                "body",
                smurg_proto::types::MAX_MAIL_BODY,
            )?;
            let rid = a.request_id.unwrap_or_else(new_request_id);
            let kind = match a.kind {
                SendKind::Status => MailKind::Status,
                SendKind::Question => MailKind::Question,
            };
            let r = Client::connect()?
                .call_id(
                    RequestId::Str(rid.clone()),
                    MailSendParams {
                        workspace: ws,
                        to: a.to,
                        kind,
                        subject: a.subject,
                        body,
                        task: a.task,
                    },
                    Duration::from_secs(60),
                )
                .map_err(|e| with_retry_hint(e, &rid))?;
            if json {
                return print_json(&r);
            }
            render::sent(&r, kind == MailKind::Question);
            Ok(())
        }
        Cmd::Check(a) => {
            need_session("check")?;
            let timeout = a.wait.then(|| a.timeout.unwrap_or(300));
            let read_cap = Duration::from_secs(timeout.unwrap_or(0) + 30);
            let mut c = Client::connect()?;
            let rid = RequestId::Str(new_request_id());
            // The mail is fetched without marking it read (`ack: false`) and acknowledged with
            // `mail.ack` only after its text was written, so a failed write loses nothing.
            let r = c.call_id(
                rid,
                MailCheckParams {
                    session: None,
                    wait: a.wait,
                    timeout_secs: timeout,
                    peek: a.peek,
                    ack: false,
                },
                read_cap,
            )?;
            let ids: Vec<MailId> = r.messages.iter().map(|m| m.mail.id).collect();
            let text = if json {
                let s = serde_json::to_string_pretty(&r)
                    .map_err(|e| CliError::new(ErrorCode::Encode, e.to_string()))?;
                format!("{s}\n")
            } else {
                // The whole text is built first and written in one go.
                render::check(&r, timeout, a.peek, &render::boundary_token())
            };
            if let Err(e) = out::write_all(&text) {
                esay!(
                    "error: internal: the mail could not be printed ({e}); it stays unread and `smurg check` shows it again"
                );
                std::process::exit(1);
            }
            if a.peek || ids.is_empty() {
                return Ok(());
            }
            c.call(MailAckParams { session: None, ids }).map_err(|e| {
                CliError::new(
                    e.code,
                    format!(
                        "the mail was printed but could not be marked read ({}); `smurg check` shows it again",
                        e.message
                    ),
                )
            })?;
            Ok(())
        }
        Cmd::Reply(a) => {
            need_session("reply")?;
            let body = read_text(
                a.body.body,
                a.body.body_file,
                "body",
                smurg_proto::types::MAX_MAIL_BODY,
            )?;
            let rid = a.request_id.unwrap_or_else(new_request_id);
            let r = Client::connect()?
                .call_id(
                    RequestId::Str(rid.clone()),
                    MailReplyParams { id: a.id, body },
                    Duration::from_secs(60),
                )
                .map_err(|e| with_retry_hint(e, &rid))?;
            if json {
                return print_json(&r);
            }
            render::sent(&r, false);
            Ok(())
        }
        Cmd::Task(TaskCmd::Start {
            to,
            spec,
            title,
            worktree,
            request_id,
        }) => {
            need_session("task start")?;
            // An agent address gives the task to that running agent.
            let to_agent = matches!(to, Address::Agent { .. } | Address::Session(_));
            let spec = read_text(
                spec.spec,
                spec.spec_file,
                "spec",
                smurg_proto::types::MAX_TASK_SPEC,
            )?;
            let rid = request_id.unwrap_or_else(new_request_id);
            let r = Client::connect()?
                .call_id(
                    RequestId::Str(rid.clone()),
                    TaskStartParams {
                        workspace: ws,
                        to,
                        spec,
                        title,
                        worktree: worktree.unwrap_or_default(),
                    },
                    Duration::from_secs(180),
                )
                .map_err(|e| with_retry_hint(e, &rid))?;
            if json {
                return print_json(&r);
            }
            render::task_started(&r.task, to_agent, r.cannot_wake);
            Ok(())
        }
        Cmd::Task(TaskCmd::List) => {
            let r = Client::connect()?.call(TaskListParams { workspace: ws })?;
            if json {
                return print_json(&r);
            }
            render::tasks(&r.tasks);
            Ok(())
        }
        Cmd::Task(TaskCmd::Show { id }) => {
            let r = Client::connect()?.call(TaskShowParams { id })?;
            if json {
                return print_json(&r);
            }
            render::task(&r.task);
            Ok(())
        }
        Cmd::Task(TaskCmd::Done { id, outcome, body }) => {
            need_session("task done")?;
            let body = read_text(
                body.body,
                body.body_file,
                "body",
                smurg_proto::types::MAX_MAIL_BODY,
            )?;
            let r = Client::connect()?.call(TaskDoneParams {
                id,
                outcome: match outcome {
                    OutcomeArg::Succeeded => TaskOutcome::Succeeded,
                    OutcomeArg::Failed => TaskOutcome::Failed,
                },
                body,
            })?;
            if json {
                return print_json(&r);
            }
            say!(
                "Recorded: task {} is {}. The requester gets your result as mail. End your turn.",
                r.task.id,
                render::state(r.task.state)
            );
            Ok(())
        }
    }
}

/// A machine named by its name or id, among the workspace's machines.
fn find_machine(
    c: &mut Client,
    ws: Option<WorkspaceId>,
    who: &str,
) -> Result<smurg_proto::ids::MachineId, CliError> {
    find_machine_here(c, ws, who).map(|(id, _)| id)
}

/// [`find_machine`], and whether it is this machine.
fn find_machine_here(
    c: &mut Client,
    ws: Option<WorkspaceId>,
    who: &str,
) -> Result<(smurg_proto::ids::MachineId, bool), CliError> {
    let r = c.call(MembersParams { workspace: ws })?;
    let machines: Vec<&MachineView> = r.members.iter().flat_map(|m| m.machines.iter()).collect();
    if let Some(m) = machines.iter().find(|m| m.machine_id.to_string() == who) {
        return Ok((m.machine_id, m.this_machine));
    }
    let named: Vec<&&MachineView> = machines.iter().filter(|m| m.name == who).collect();
    match named.as_slice() {
        [m] => Ok((m.machine_id, m.this_machine)),
        [] => Err(CliError::new(
            ErrorCode::NotFound,
            format!(
                "no machine named {:?} in this workspace",
                sanitize::show_line(who)
            ),
        )),
        _ => Err(CliError::new(
            ErrorCode::BadRequest,
            format!(
                "several machines are named {:?}; give its id",
                sanitize::show_line(who)
            ),
        )),
    }
}

fn cmd_files(cmd: FilesCmd, ws: Option<WorkspaceId>, json: bool) -> Result<(), CliError> {
    let mut c = Client::connect()?;
    let (path, at) = match &cmd {
        FilesCmd::List { path, at, .. } => (path.clone().unwrap_or_default(), at),
        FilesCmd::Read { path, at } => (path.clone(), at),
    };
    // A path as people type it: no leading `./` or `/`, no trailing `/`.
    let path = path.trim_start_matches("./").trim_matches('/').to_string();
    let path = if path == "." { String::new() } else { path };
    let machine = match &at.machine {
        Some(m) => Some(find_machine(&mut c, ws, m)?),
        None => None,
    };
    let file = smurg_proto::types::FileRef {
        worktree: at.worktree.clone(),
        path,
    };
    match cmd {
        FilesCmd::List { recursive, .. } => {
            let r = c.call(FilesListParams {
                workspace: ws,
                machine,
                dir: file,
                recursive,
            })?;
            if json {
                return print_json(&r);
            }
            render::files(&r.entries);
            Ok(())
        }
        FilesCmd::Read { .. } => {
            let r = c.call(FilesReadParams {
                workspace: ws,
                machine,
                file,
            })?;
            if json {
                return print_json(&r);
            }
            // The file's bytes, as they are, are what `files read` is for (like `cat`). On a terminal
            // they go through the remote terminal filter first: another member may have written the
            // file (no clipboard, title or device control strings reach the terminal).
            let data: &[u8] = r.data.as_ref();
            let shown = if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
                attach::filter_once(data, true, false)
            } else {
                data.to_vec()
            };
            out::write_bytes(&shown).map_err(|e| out::end(&e))
        }
    }
}

fn cmd_skills(cmd: SkillsCmd) -> skills::Request {
    match cmd {
        SkillsCmd::Get { name, reference } => skills::Request::Get { name, reference },
        SkillsCmd::List => skills::Request::List,
    }
}

/// `smurg daemon --background`.
fn daemon_background(ui_bridge: Option<u16>, json: bool) -> Result<(), CliError> {
    if ui_bridge.is_some() {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            "--background and --ui-bridge exclude each other (the bridge is for a daemon in the foreground, in development and tests)",
        ));
    }
    let s = setup::start_background()?;
    let log = s.log.to_string_lossy().into_owned();
    if s.started {
        let pid = s.pid.unwrap_or_default();
        if json {
            return print_json(&serde_json::json!({
                "started": true, "pid": pid, "version": env!("CARGO_PKG_VERSION"), "log": log,
            }));
        }
        say!(
            "smurg daemon {} started in the background (pid {pid}); log: {log}",
            env!("CARGO_PKG_VERSION")
        );
        if let Some(note) = client::daemon_state_dir()
            .ok()
            .and_then(|dir| smurg_daemon::os::open_state_note(&dir))
        {
            esay!("{note}");
        }
        return Ok(());
    }
    let mut c = Client::connect()?;
    // A daemon that took the connection and hangs is said as `smurg setup` says it, after as long.
    c.limit_calls(Instant::now() + setup::CALL_LIMIT, setup::CALL_LIMIT);
    let no_answer = |e: CliError| {
        if e.code == ErrorCode::Timeout {
            CliError::new(ErrorCode::Unavailable, setup::no_answer_detail().1)
        } else {
            e
        }
    };
    let (version, pid) = match c.call(StatusParams {}) {
        Ok(st) => (Some(st.version), Some(st.pid)),
        // Only a daemon of an older smurg (its `session.me` has no standing) is reported as one;
        // any other refusal stands.
        Err(e) if c.refused_by_older(&e).map_err(no_answer)? => (None, None),
        Err(e) => return Err(no_answer(e)),
    };
    if json {
        return print_json(&serde_json::json!({
            "started": false, "pid": pid, "version": version, "log": log,
        }));
    }
    match (version, pid) {
        (Some(v), Some(p)) => say!("smurg daemon {} is running already (pid {p})", render::l(&v)),
        _ => say!("smurg daemon is running already (an older smurg)"),
    }
    Ok(())
}

fn run_daemon(ui_bridge: Option<u16>, detached_child: bool) -> Result<(), CliError> {
    // The background start's child leaves the session and the process group of the command that
    // started it, so the end of that command (a tool call of Claude Code) does not reach it.
    if detached_child && let Err(e) = smurg_daemon::os::leave_terminal() {
        esay!("smurg daemon: setsid failed: {e}");
    }
    let mut cfg = smurg_daemon::Config::from_env()?;
    cfg.ui_bridge = ui_bridge;
    cfg.skill_stub = SKILL_STUB.to_string();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async move {
        let handle = smurg_daemon::Daemon::start(cfg).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                CliError::new(ErrorCode::Conflict, e.to_string())
            } else {
                CliError::new(ErrorCode::Internal, format!("cannot start the daemon: {e}"))
            }
        })?;
        let d = handle.daemon().clone();
        // The background start says this itself; its child's output goes to the log.
        if !detached_child && let Some(note) = smurg_daemon::os::open_state_note(&d.paths().root) {
            esay!("{note}");
        }
        // A daemon started in a terminal or by the interface is no background start: the plugin must not
        // start one again after it ends (a Ctrl-C is no `smurg stop`).
        if !detached_child {
            match std::fs::remove_file(d.paths().daemon_started()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => esay!("smurg daemon: cannot remove run/daemon.started: {e}"),
            }
        }
        esay!(
            "smurg daemon {} on {} ({}), socket {}",
            env!("CARGO_PKG_VERSION"),
            d.machine_name(),
            d.machine_id(),
            d.paths().socket().display()
        );
        if let Some(a) = handle.bridge_addr() {
            esay!("ui bridge: ws://{a}/?token=<run/owner.token>");
        }
        let stopper = d.clone();
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
                stopper.stop();
            });
        }
        // Windows has no `SIGTERM`: Ctrl-C, Ctrl-Break, and the end of the console or of the login.
        #[cfg(windows)]
        {
            let mut ctrl_break = tokio::signal::windows::ctrl_break()?;
            let mut close = tokio::signal::windows::ctrl_close()?;
            let mut shutdown = tokio::signal::windows::ctrl_shutdown()?;
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = ctrl_break.recv() => {}
                    _ = close.recv() => {}
                    _ = shutdown.recv() => {}
                }
                stopper.stop();
            });
        }
        handle.wait().await;
        esay!("smurg daemon {} stopped", env!("CARGO_PKG_VERSION"));
        Ok::<(), CliError>(())
    })
}
