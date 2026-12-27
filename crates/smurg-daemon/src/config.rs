//! The daemon's configuration: where the state lives, which programs it starts, and its timings.

use smurg_proto::types::AgentKind;
use std::path::PathBuf;
use std::time::Duration;

/// The timings of section 7 and 8. The defaults are the designed values; tests may shorten them.
#[derive(Debug, Clone)]
pub struct Timings {
    /// `working` falls back to `idle` after this much terminal silence (30 s).
    pub silence_idle: Duration,
    /// A session still `starting` after this long becomes an inbox item (10 s).
    pub starting_inbox: Duration,
    /// The idle note waits until nobody typed into the terminal for this long (3 s).
    pub typing_quiet: Duration,
    /// How often held wake notes and the status fallbacks are checked again (2 s).
    pub recheck: Duration,
    /// The pause between the pasted note and its Enter.
    pub paste_enter_delay: Duration,
    /// Output coalescing: the longest wait (5 ms).
    pub coalesce: Duration,
    /// `working` after a tool start and `waiting` fall back to `idle` after this much terminal
    /// silence (120 s): Esc during a tool call or a dismissed dialog runs no hook.
    pub stuck_idle: Duration,
    /// Mail announced in a `Stop` answer still unread after this long gets the idle note (20 s): the
    /// hook's answer may never have reached Claude Code.
    pub stop_grace: Duration,
    /// How long `join` waits for the owner's approval of a machine of an existing member (100 s).
    pub join_wait: Duration,
    /// The pause between two join attempts while it waits (10 s).
    pub join_retry: Duration,
    /// A pause after the relay confirmed a login and before it is stored (0; tests widen the time in
    /// which the login is finishing).
    pub login_finish_delay: Duration,
    /// A pause before a task that was not held is given to the running agent it names (0; tests let
    /// the agent exit in that time).
    pub give_task_delay: Duration,
    /// A pause after a `TaskUpdate` made a task final and before this machine writes its requester
    /// the note (0; tests let the worker's account leave in that time).
    pub final_note_delay: Duration,
    /// How long a second register of one Claude Code waits for the first one to be done (5 s).
    pub register_wait: Duration,
    /// A pause inside a register of a Claude Code, while it holds that Claude Code (0; tests make a
    /// second register run out of time).
    pub register_hold: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            silence_idle: Duration::from_secs(30),
            starting_inbox: Duration::from_secs(10),
            typing_quiet: Duration::from_secs(3),
            recheck: Duration::from_secs(2),
            paste_enter_delay: Duration::from_millis(300),
            coalesce: Duration::from_millis(5),
            stuck_idle: Duration::from_secs(120),
            stop_grace: Duration::from_secs(20),
            join_wait: Duration::from_secs(100),
            join_retry: Duration::from_secs(10),
            login_finish_delay: Duration::ZERO,
            give_task_delay: Duration::ZERO,
            final_note_delay: Duration::ZERO,
            register_wait: Duration::from_secs(5),
            register_hold: Duration::ZERO,
        }
    }
}

/// The fallback stub when the executable did not hand one in (the CLI always does).
const FALLBACK_STUB: &str = "---\nname: smurg\ndescription: Message other agents and give them tasks through smurg.\n---\n\n# smurg\n\nRun `smurg skills get smurg` and follow the guide it prints.\n";

/// What the daemon needs to run.
#[derive(Debug, Clone)]
pub struct Config {
    /// The state directory (`$SMURG_HOME` or `~/.smurg/node`).
    pub state_dir: PathBuf,
    /// The `smurg` executable that hooks and agents run (the running executable by default).
    pub smurg_exe: PathBuf,
    /// The Claude Code program (`SMURG_CLAUDE_BIN`, default `claude` on PATH).
    pub claude_bin: String,
    /// The Codex CLI (`SMURG_CODEX_BIN`, default `codex` on PATH).
    pub codex_bin: String,
    /// The Antigravity CLI (`SMURG_AGY_BIN`, default `agy` on PATH).
    pub agy_bin: String,
    /// The machine name; the `config.json` value or the host name when `None`.
    pub machine_name: Option<String>,
    /// Serve the local API as a WebSocket on 127.0.0.1 at this port (`--ui-bridge`; 0 picks a free
    /// port).
    pub ui_bridge: Option<u16>,
    /// The text of `skills/smurg/SKILL.md` in the plugin directory.
    pub skill_stub: String,
    /// The timings.
    pub timings: Timings,
    /// The person's home folder (`$HOME` when `None`): a Claude Code does not register by itself in a
    /// workspace whose folder is or holds it.
    pub home_dir: Option<PathBuf>,
}

impl Config {
    /// A configuration from the environment: `SMURG_HOME`, `SMURG_CLAUDE_BIN`, `SMURG_CODEX_BIN`,
    /// `SMURG_AGY_BIN`, the running executable.
    pub fn from_env() -> std::io::Result<Self> {
        let state_dir = default_state_dir()?;
        let smurg_exe = std::env::current_exe()?;
        let bin =
            |var: &str, agent: AgentKind| std::env::var(var).unwrap_or_else(|_| agent.command().to_string());
        Ok(Config {
            state_dir,
            smurg_exe,
            claude_bin: bin("SMURG_CLAUDE_BIN", AgentKind::Claude),
            codex_bin: bin("SMURG_CODEX_BIN", AgentKind::Codex),
            agy_bin: bin("SMURG_AGY_BIN", AgentKind::Antigravity),
            machine_name: None,
            ui_bridge: None,
            skill_stub: FALLBACK_STUB.to_string(),
            timings: Timings::default(),
            home_dir: None,
        })
    }

    /// A configuration for a state directory, with defaults for the rest.
    pub fn new(state_dir: impl Into<PathBuf>, smurg_exe: impl Into<PathBuf>) -> Self {
        Config {
            state_dir: state_dir.into(),
            smurg_exe: smurg_exe.into(),
            claude_bin: "claude".to_string(),
            codex_bin: "codex".to_string(),
            agy_bin: "agy".to_string(),
            machine_name: None,
            ui_bridge: None,
            skill_stub: FALLBACK_STUB.to_string(),
            timings: Timings::default(),
            home_dir: None,
        }
    }

    /// The program of an agent: [`Config::claude_bin`], [`Config::codex_bin`] or [`Config::agy_bin`].
    pub fn agent_bin(&self, agent: AgentKind) -> &str {
        match agent {
            AgentKind::Claude => &self.claude_bin,
            AgentKind::Codex => &self.codex_bin,
            AgentKind::Antigravity => &self.agy_bin,
        }
    }

    /// The variable that names an agent's program for the daemon.
    pub fn agent_bin_var(agent: AgentKind) -> &'static str {
        match agent {
            AgentKind::Claude => "SMURG_CLAUDE_BIN",
            AgentKind::Codex => "SMURG_CODEX_BIN",
            AgentKind::Antigravity => "SMURG_AGY_BIN",
        }
    }
}

/// Variables Claude Code sets in the processes it starts, and smurg's own session variables.
pub const CHILD_ENV: &[&str] = &[
    "CLAUDECODE",
    "AI_AGENT",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_ENV_FILE",
    "CLAUDE_PROJECT_DIR",
    "CLAUDE_JOB_DIR",
    "TRACEPARENT",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_TMPDIR",
    "CLAUDE_CODE_INVOKED_SKILLS",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS",
    "CLAUDE_CODE_ARTIFACT",
    "SMURG_SESSION",
    "SMURG_SESSION_TOKEN",
    "SMURG_SOCKET",
    "SMURG_WORKSPACE",
    "NoDefaultCurrentDirectoryInExePath",
    // Codex gives its tool commands the thread id, and marks a command that runs in its sandbox;
    // Antigravity gives its hooks and commands the conversation id (section 7b). A session smurg
    // starts from such a process must not be taken for that registered agent. `CODEX_HOME` stays: it
    // selects the person's Codex configuration.
    "CODEX_THREAD_ID",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "ANTIGRAVITY_CONVERSATION_ID",
];

/// Prefixes of variables Claude Code sets in the processes it starts.
pub const CHILD_ENV_PREFIXES: &[&str] = &[
    "CLAUDE_CODE_MESSAGING_",
    "CLAUDE_CODE_STARTER_",
    "CLAUDE_PLUGIN_",
    "CLAUDE_AGENT_SDK_",
    "CLAUDE_PREVIEW_",
];

/// True for a variable that a process smurg starts must not inherit: one of [`CHILD_ENV`], one that
/// starts with one of [`CHILD_ENV_PREFIXES`], and `GIT_EDITOR` when it is `true` (Claude Code sets that;
/// it would make `git commit` without `-m` abort in every terminal of the interface). Settings such as
/// `SMURG_HOME`, `CLAUDE_CODE_USE_BEDROCK`, `ANTHROPIC_*` or `HTTPS_PROXY` are not in the list.
pub fn is_child_env(name: &str, value: &str) -> bool {
    CHILD_ENV.contains(&name)
        || CHILD_ENV_PREFIXES.iter().any(|p| name.starts_with(p))
        || (name == "GIT_EDITOR" && value == "true")
}

/// True when the smurg plugin is installed for `agent` in this smurg's version: always for Claude
/// Code (smurg hands its sessions the plugin folder, `--plugin-dir`); for Codex and Antigravity when
/// the first line of `plugin.installed.<agent>` in the state folder is this smurg's version
/// ([`StatePaths::agent_plugin_installed`]). Neither agent takes a plugin folder on its command line,
/// so a session smurg starts has smurg's hooks only through the installed plugin, and both agents keep
/// a copy of it: a marker of another version means a copy of another smurg.
pub fn agent_plugin_installed(paths: &StatePaths, agent: AgentKind) -> bool {
    if agent == AgentKind::Claude {
        return true;
    }
    std::fs::read_to_string(paths.agent_plugin_installed(agent))
        .ok()
        .and_then(|t| t.lines().next().map(|l| l.trim() == env!("CARGO_PKG_VERSION")))
        .unwrap_or(false)
}

/// `$SMURG_HOME`, or `~/.smurg/node`.
pub fn default_state_dir() -> std::io::Result<PathBuf> {
    if let Some(h) = std::env::var_os("SMURG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(h));
    }
    let home = crate::util::home_dir().ok_or_else(|| {
        std::io::Error::other(format!("{} is not set; set SMURG_HOME", crate::util::HOME_VAR))
    })?;
    Ok(home.join(".smurg").join("node"))
}

/// The paths inside the state directory (section 11).
#[derive(Debug, Clone)]
pub struct StatePaths {
    /// The state directory.
    pub root: PathBuf,
}

impl StatePaths {
    /// The paths under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        StatePaths { root: root.into() }
    }
    /// `run/`.
    pub fn run(&self) -> PathBuf {
        self.root.join("run")
    }
    /// `run/daemon.lock`: locked by the daemon that runs on this folder.
    pub fn lock(&self) -> PathBuf {
        self.run().join("daemon.lock")
    }
    /// `run/daemon.sock`.
    pub fn socket(&self) -> PathBuf {
        self.run().join(smurg_proto::local::SOCKET_NAME)
    }
    /// `run/owner.token`.
    pub fn owner_token(&self) -> PathBuf {
        self.run().join(smurg_proto::local::OWNER_TOKEN_NAME)
    }
    /// `run/daemon.log`: the log of a daemon started in the background.
    pub fn daemon_log(&self) -> PathBuf {
        self.run().join("daemon.log")
    }
    /// `run/daemon.started`: a daemon was started in the background and not stopped with `smurg stop`
    /// (two lines: the pid the background start saw and the start time in unix seconds).
    pub fn daemon_started(&self) -> PathBuf {
        self.run().join("daemon.started")
    }
    /// `plugin.installed`: `smurg setup` installed the plugin (two lines: the smurg version and the
    /// marketplace folder).
    pub fn plugin_installed(&self) -> PathBuf {
        self.root.join("plugin.installed")
    }
    /// `plugin.installed.<agent>` (`codex`, `antigravity`): the marker of the plugin installed for
    /// that agent (section 7b). Its first line is the smurg version that installed it. Whoever installs
    /// the plugin into that agent (`smurg setup`, `smurg plugin install`) writes it after the agent's
    /// own install command succeeded, and removes it when it uninstalls; [`agent_plugin_installed`]
    /// reads it.
    pub fn agent_plugin_installed(&self, agent: AgentKind) -> PathBuf {
        self.root.join(format!("plugin.installed.{}", agent.as_str()))
    }
    /// `node.key`.
    pub fn node_key(&self) -> PathBuf {
        self.root.join("node.key")
    }
    /// `config.json`.
    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }
    /// `credentials.json`.
    pub fn credentials(&self) -> PathBuf {
        self.root.join("credentials.json")
    }
    /// `ended.json`: deleted workspaces the relay does not know of yet.
    pub fn ended(&self) -> PathBuf {
        self.root.join("ended.json")
    }
    /// `computers.json`: the other computers of the account that this one has met.
    pub fn computers(&self) -> PathBuf {
        self.root.join("computers.json")
    }
    /// `plugin/`: the plugin directory of the sessions smurg starts (`claude --plugin-dir`).
    pub fn plugin(&self) -> PathBuf {
        self.root.join("plugin")
    }
    /// `marketplace/`: a Claude Code plugin marketplace of one plugin, for a person's own Claude Code
    /// (`smurg setup` or `smurg plugin install`).
    pub fn marketplace(&self) -> PathBuf {
        self.root.join("marketplace")
    }
    /// `marketplace/smurg/`: that plugin.
    pub fn marketplace_plugin(&self) -> PathBuf {
        self.marketplace().join("smurg")
    }
    /// `codex-marketplace/`: a Codex plugin marketplace of one plugin (section 7b; `codex plugin
    /// marketplace add` takes this folder).
    pub fn codex_marketplace(&self) -> PathBuf {
        self.root.join("codex-marketplace")
    }
    /// `codex-marketplace/plugins/smurg/`: that plugin.
    pub fn codex_plugin(&self) -> PathBuf {
        self.codex_marketplace().join("plugins/smurg")
    }
    /// `agy-plugin/`: the plugin for Antigravity (section 7b; `agy plugin install` takes this folder).
    pub fn agy_plugin(&self) -> PathBuf {
        self.root.join("agy-plugin")
    }
    /// The folder an agent's install command takes: [`StatePaths::marketplace`] (Claude Code),
    /// [`StatePaths::codex_marketplace`] or [`StatePaths::agy_plugin`].
    pub fn agent_install_dir(&self, agent: AgentKind) -> PathBuf {
        match agent {
            AgentKind::Claude => self.marketplace(),
            AgentKind::Codex => self.codex_marketplace(),
            AgentKind::Antigravity => self.agy_plugin(),
        }
    }
    /// `run/external/`: the link files of the registered sessions.
    pub fn external(&self) -> PathBuf {
        self.run().join(smurg_proto::local::EXTERNAL_DIR_NAME)
    }
    /// `run/external/<pid>.json`: the link file of the registered agent with this process id.
    pub fn external_link(&self, claude_pid: u32) -> PathBuf {
        self.external().join(format!("{claude_pid}.json"))
    }
    /// `run/external/<agent>-<id>.json`: the second link file of a registered Codex or Antigravity,
    /// named by its own session id ([`smurg_proto::local::agent_link_name`]); `None` for an id that
    /// names no file.
    pub fn agent_link(&self, agent: AgentKind, id: &str) -> Option<PathBuf> {
        smurg_proto::local::agent_link_name(agent, id).map(|n| self.external().join(n))
    }
    /// `run/left/`: a file per Claude Code process id that left (`session.leave`).
    pub fn left(&self) -> PathBuf {
        self.run().join(smurg_proto::local::LEFT_DIR_NAME)
    }
    /// `run/left/<pid>`: the Claude Code with this process id left its workspace.
    pub fn left_marker(&self, claude_pid: u32) -> PathBuf {
        self.left().join(claude_pid.to_string())
    }
    /// `workspaces/`.
    pub fn workspaces(&self) -> PathBuf {
        self.root.join("workspaces")
    }
    /// `workspaces/<id>/`.
    pub fn workspace(&self, id: &smurg_proto::ids::WorkspaceId) -> PathBuf {
        self.workspaces().join(id.to_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_plugin_marker_of_an_agent_holds_this_version() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::new(dir.path());
        assert!(agent_plugin_installed(&paths, AgentKind::Claude));
        assert!(!agent_plugin_installed(&paths, AgentKind::Codex));
        let marker = paths.agent_plugin_installed(AgentKind::Codex);
        assert!(marker.ends_with("plugin.installed.codex"));
        std::fs::write(&marker, "0.0.1\n").unwrap();
        assert!(
            !agent_plugin_installed(&paths, AgentKind::Codex),
            "another version"
        );
        std::fs::write(&marker, format!("{}\n/some/where\n", env!("CARGO_PKG_VERSION"))).unwrap();
        assert!(agent_plugin_installed(&paths, AgentKind::Codex));
        assert!(!agent_plugin_installed(&paths, AgentKind::Antigravity));
    }

    #[test]
    fn agent_variables_are_not_inherited() {
        for n in ["CODEX_THREAD_ID", "ANTIGRAVITY_CONVERSATION_ID"] {
            assert!(is_child_env(n, "x"), "{n}");
        }
        assert!(!is_child_env("CODEX_HOME", "/h/.codex"));
    }
}
