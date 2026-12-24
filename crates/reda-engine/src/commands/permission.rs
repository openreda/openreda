//! The `permission.*` Commands: what agents may do, and what they did.
//! The grants and the check
//! are in [`crate::permissions`].

use std::path::PathBuf;

use reda_command::permission::{AuditEntry, Grant, GrantScope, Permission};
use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Need, Registry, Unavailable,
};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn register_all(registry: &mut Registry) {
    registry.add(PermissionList);
    registry.add(PermissionGrant);
    registry.add(PermissionRevoke);
}

struct PermissionList;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// Only the grants this agent has, those for every agent included.
    #[serde(default)]
    actor: Option<String>,
    /// Only grants of this scope.
    #[serde(default)]
    scope: Option<GrantScope>,
    /// How many of the newest runs to return from the audit history. Defaults to 0.
    #[serde(default)]
    #[schemars(range(max = 1000))]
    history: usize,
}

#[derive(Serialize, JsonSchema)]
struct ListResult {
    /// Who is asking.
    actor: String,
    /// Whether that is the user at the app, who sees everyone's grants and can give them.
    administrator: bool,
    grants: Vec<Grant>,
    /// The newest first. Runs of the user at the app are only in it when they gave or took
    /// a grant, and queries only when they were denied.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    history: Vec<AuditEntry>,
}

impl Command for PermissionList {
    const META: Meta = Meta {
        id: "permission.list",
        title: "List Permissions",
        description: "Lists the grants in force: which agent may do what, for how long, with \
                      which Commands and in which folders. An agent sees its own; the user \
                      at the app sees all. With `history`, also the newest runs from the \
                      local audit history: who ran what, under which grant, on which \
                      objects and files.",
        category: "permission",
        icon: "inspect",
        kind: Kind::Query,
    };
    type Params = ListParams;
    type Output = ListResult;

    fn available(&self, _: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        Ok(())
    }

    /// None: an agent can always see what it may do.
    fn needs(&self, _: &Value) -> Vec<Need> {
        Vec::new()
    }

    fn run(&self, cx: &mut Context<'_>, p: ListParams) -> Result<ListResult, CommandError> {
        let mut out = cx.authority().granted(p.history)?;
        out.grants.retain(|g| {
            p.scope.is_none_or(|scope| g.scope == scope)
                && (p.actor.is_none() || g.actor.is_none() || g.actor == p.actor)
        });
        if let Some(actor) = &p.actor {
            out.history.retain(|e| e.actor == *actor);
        }
        Ok(ListResult {
            actor: out.actor,
            administrator: out.administrator,
            grants: out.grants,
            history: out.history,
        })
    }
}

struct PermissionGrant;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GrantParams {
    /// The agent's name, as it connects; every agent when left out.
    #[serde(default)]
    actor: Option<String>,
    /// What it may do.
    permission: Permission,
    /// For one run, this session, the open Project, or always.
    scope: GrantScope,
    /// Only with these Commands; with any when left out.
    #[serde(default)]
    commands: Vec<String>,
    /// Only with files in these folders; anywhere when left out.
    #[serde(default)]
    roots: Vec<PathBuf>,
    /// Only for the candidate with this digest.
    #[serde(default)]
    candidate: Option<String>,
}

impl Command for PermissionGrant {
    const META: Meta = Meta {
        id: "permission.grant",
        title: "Grant Permission",
        description: "Lets an agent do one thing: once, until REDA closes, always for the \
                      open Project, or always. Only the user can, in the app: any other \
                      caller is refused, whatever its params say. Returns the grant with \
                      its `id`, for `permission.revoke`. It is never written into a \
                      script.",
        category: "permission",
        icon: "permission_add",
        kind: Kind::File,
    };
    type Params = GrantParams;
    type Output = Grant;

    fn paths(&self) -> &'static [&'static str] {
        &["roots"]
    }

    /// None that could be granted: the authority itself lets only the user through.
    fn needs(&self, _: &Value) -> Vec<Need> {
        Vec::new()
    }

    fn run(&self, cx: &mut Context<'_>, p: GrantParams) -> Result<Grant, CommandError> {
        if p.actor.as_ref().is_some_and(|name| name.trim().is_empty()) {
            return Err(CommandError::invalid_params(
                "/actor",
                "/actor: an agent has a name; leave it out for every agent",
            ));
        }
        if p.permission == Permission::GeneratorRun && p.candidate.is_none() {
            return Err(CommandError::invalid_params(
                "/candidate",
                "/candidate: a grant to run a generator is for one program. Give the `approval` \
                 that library.generator.describe returns",
            ));
        }
        let grant = Grant {
            id: cx.new_id(),
            actor: p.actor.map(|name| name.trim().to_owned()),
            permission: p.permission,
            scope: p.scope,
            project: None,
            commands: p.commands,
            roots: p.roots,
            candidate: p.candidate,
            granted: None,
            built_in: false,
        };
        cx.authority().grant(grant, cx.now())
    }
}

struct PermissionRevoke;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RevokeParams {
    /// The grant's `id`, from `permission.list`.
    grant: Uuid,
}

impl Command for PermissionRevoke {
    const META: Meta = Meta {
        id: "permission.revoke",
        title: "Revoke Permission",
        description: "Takes a grant back, one REDA starts with included. A run under way \
                      goes on; the next is refused. Only the user can, in the app. Returns \
                      the grant as it was.",
        category: "permission",
        icon: "delete",
        kind: Kind::File,
    };
    type Params = RevokeParams;
    type Output = Grant;

    fn needs(&self, _: &Value) -> Vec<Need> {
        Vec::new()
    }

    fn run(&self, cx: &mut Context<'_>, p: RevokeParams) -> Result<Grant, CommandError> {
        cx.authority().revoke(p.grant)
    }
}
