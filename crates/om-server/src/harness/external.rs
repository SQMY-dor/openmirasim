//! Host-operator registration of several independent ACP agent programs.

use super::probe::{apply_safe_base_env, is_safe_path_segment, resolve_executable};
use super::{ExternalAgentInfo, HarnessRegistry, RegistryEntry};
use crate::acp::{AcpHarness, AcpHarnessOptions};
use om_core::ids::SpaceId;
use om_core::sandbox::CommandSpec;
use om_core::{CoreError, CoreResult};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const MAX_CONFIG_BYTES: usize = 128 * 1024;
const MAX_AGENTS: usize = 64;
const MAX_ARGUMENTS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalAgents {
    agents: Vec<AgentConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentConfig {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    readonly_paths: Vec<PathBuf>,
    network: Option<bool>,
    init_timeout_seconds: Option<u16>,
}

/// Loads a host-controlled file and registers its programs in one operation.
/// The selected space receives the catalog and can run the agents through the
/// same worktree, sandbox, permission and model proxy as the built-in adapters.
pub fn load_external_acp_agents(
    path: &Path,
    registry: &HarnessRegistry,
    space: &SpaceId,
) -> CoreResult<usize> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take((MAX_CONFIG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    register_from_slice(&bytes, registry, space)
}

fn register_from_slice(
    bytes: &[u8],
    registry: &HarnessRegistry,
    space: &SpaceId,
) -> CoreResult<usize> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(CoreError::InvalidInput(
            "external agent file is too large".into(),
        ));
    }
    let config: ExternalAgents = serde_json::from_slice(bytes).map_err(|e| {
        CoreError::InvalidInput(format!(
            "invalid external agent file at line {} column {}",
            e.line(),
            e.column()
        ))
    })?;
    if config.agents.len() > MAX_AGENTS {
        return Err(CoreError::InvalidInput("too many external agents".into()));
    }
    let mut entries = BTreeMap::new();
    for agent in config.agents {
        let id = agent.id.clone();
        if !is_safe_path_segment(&id) || id.len() > 64 || entries.contains_key(&id) {
            return Err(CoreError::InvalidInput(
                "external agent IDs must be unique and URL-safe".into(),
            ));
        }
        entries.insert(id, build_agent(agent, space)?);
    }
    let count = entries.len();
    let mut registry = registry
        .inner
        .write()
        .map_err(|_| CoreError::Storage("agent registry unavailable".into()))?;
    if let Some(id) = entries.keys().find(|id| registry.contains_key(*id)) {
        return Err(CoreError::InvalidInput(format!(
            "agent ID '{id}' is already registered"
        )));
    }
    registry.extend(entries);
    Ok(count)
}

fn build_agent(config: AgentConfig, space: &SpaceId) -> CoreResult<RegistryEntry> {
    let invalid = || {
        CoreError::InvalidInput(format!(
            "invalid external agent definition for '{}'",
            config.id
        ))
    };
    let name = config.name.trim();
    let description = config.description.trim();
    if name.is_empty()
        || name.chars().count() > 72
        || name.chars().any(char::is_control)
        || description.chars().count() > 320
        || config.args.len() > MAX_ARGUMENTS
        || config
            .args
            .iter()
            .any(|arg| arg.len() > 4096 || arg.contains('\0'))
        || config.readonly_paths.len() > 20
    {
        return Err(invalid());
    }
    let program = Path::new(&config.program);
    if config.program.trim().is_empty()
        || config.program.contains('\0')
        || (program.components().count() > 1 && !program.is_absolute())
    {
        return Err(invalid());
    }
    let resolved = resolve_executable(&config.program)
        .ok_or_else(|| {
            CoreError::InvalidInput(format!(
                "host executable was not found for external agent '{}'",
                config.id
            ))
        })?
        .canonicalize()?;
    let program = resolved.to_str().ok_or_else(invalid)?;
    let timeout = config.init_timeout_seconds.unwrap_or(30);
    if !(1..=120).contains(&timeout) {
        return Err(invalid());
    }
    let mut options = AcpHarnessOptions {
        init_timeout: Duration::from_secs(u64::from(timeout)),
        network: config.network.unwrap_or(true),
        // Mount the exact executable, not its whole directory or the user's home.
        readonly_paths: vec![resolved.clone()],
    };
    for runtime in config.readonly_paths {
        if !runtime.is_absolute() || runtime.parent().is_none() {
            return Err(invalid());
        }
        let runtime = runtime.canonicalize()?;
        if runtime.parent().is_none() {
            return Err(invalid());
        }
        if !options.readonly_paths.contains(&runtime) {
            options.readonly_paths.push(runtime);
        }
    }
    let command = apply_safe_base_env(CommandSpec::new(program).args(config.args));
    Ok(RegistryEntry {
        harness: Arc::new(AcpHarness::with_options(&config.id, command, options)),
        external: Some(ExternalAgentInfo {
            space_id: space.clone(),
            name: name.to_owned(),
            description: description.to_owned(),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn registers_all_agents_atomically_and_only_lists_them_in_their_space() {
        let registry = HarnessRegistry::with_phase0_defaults();
        let assigned = SpaceId::new();
        let unrelated = SpaceId::new();
        let exe = std::env::current_exe().unwrap();
        let spec = |id: &str, name: &str| json!({"id":id,"name":name,"program":exe});
        let invalid = json!({"agents":[spec("external-one","One"),spec("mock","Override")]});
        assert!(register_from_slice(invalid.to_string().as_bytes(), &registry, &assigned).is_err());
        assert!(registry.get("external-one").is_none());
        let valid = json!({"agents":[spec("external-one","One"),spec("external-two","Two")]});
        assert_eq!(
            register_from_slice(valid.to_string().as_bytes(), &registry, &assigned).unwrap(),
            2
        );
        assert!(
            registry
                .require_for_space("external-one", &assigned)
                .is_ok()
        );
        assert!(
            registry
                .require_for_space("external-one", &unrelated)
                .is_err()
        );
        assert_eq!(
            registry
                .list_for_space(&assigned)
                .iter()
                .filter(|h| h.source.is_some())
                .count(),
            2
        );
        assert!(
            registry
                .list_for_space(&unrelated)
                .iter()
                .all(|h| h.source.is_none())
        );
    }
}
