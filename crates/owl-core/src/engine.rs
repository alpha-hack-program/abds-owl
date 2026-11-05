//! Tool dispatch.
//!
//! Every call goes through `Engine::call`, which is the only place that
//! decides authorization, mints a `result_id` and writes an audit row. A tool
//! handler therefore cannot forget to do any of the three.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::authz::{Claims, Outcome, RoleReq, server_role};
use crate::error::{ErrorCode, OwlError, OwlResult};
use crate::seed::{Seed, seed};
use crate::store::{AuditRow, Store, ToolResultRow, hash_json};
use crate::time::ScenarioTime;
use crate::tools;
use crate::world::{RestrictedRef, World};

/// The six servers. Each owns a schema and a set of tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ServerId {
    Fusion,
    J2Intel,
    J3Ops,
    J4Logistics,
    Maneuver,
    Fires,
}

impl ServerId {
    /// The deployment name, which is also the Envoy role stem.
    pub fn name(self) -> &'static str {
        match self {
            Self::Fusion => "mcp-fusion",
            Self::J2Intel => "mcp-j2-intel",
            Self::J3Ops => "mcp-j3-ops",
            Self::J4Logistics => "mcp-j4-logistics",
            Self::Maneuver => "mcp-maneuver",
            Self::Fires => "mcp-fires",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    /// Realm role Envoy requires to reach the server at all.
    pub fn envoy_role(self) -> String {
        server_role(self.name())
    }

    pub fn tools(self) -> &'static [ToolSpec] {
        match self {
            Self::Fusion => tools::fusion::TOOLS,
            Self::J2Intel => tools::j2_intel::TOOLS,
            Self::J3Ops => tools::j3_ops::TOOLS,
            Self::J4Logistics => tools::j4_logistics::TOOLS,
            Self::Maneuver => tools::maneuver::TOOLS,
            Self::Fires => tools::fires::TOOLS,
        }
    }

    pub fn tool(self, name: &str) -> Option<&'static ToolSpec> {
        self.tools().iter().find(|t| t.name == name)
    }

    /// This server's tool name on the shared MCP Gateway, e.g.
    /// `mcp_j2_intel_assess_threat` -- the gateway disambiguates backends
    /// by tool-name prefix after parsing the JSON-RPC body, confirmed
    /// against the live MCPServerRegistration objects' own PREFIX column
    /// (`mcp_j2_intel_`, `mcp_j3_ops_`, ...). `name()` with the `mcp-`
    /// stripped and remaining `-` turned into `_`.
    pub fn gateway_tool_name(self, tool: &str) -> String {
        format!(
            "mcp_{}_{}",
            self.name().trim_start_matches("mcp-").replace('-', "_"),
            tool
        )
    }

    pub const ALL: [Self; 6] = [
        Self::Fusion,
        Self::J2Intel,
        Self::J3Ops,
        Self::J4Logistics,
        Self::Maneuver,
        Self::Fires,
    ];
}

/// A tool's contract: its name, what it does, the roles it needs and the JSON
/// schema its arguments must satisfy.
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub roles: RoleReq,
    /// Built on demand rather than stored, so a spec stays a `const`.
    pub schema: fn() -> serde_json::Value,
}

/// Everything a tool handler is given.
pub struct ToolCtx<'a> {
    pub world: &'a World,
    pub store: &'a Store,
    pub claims: &'a Claims,
    pub args: &'a serde_json::Value,
    pub seed: &'static Seed,
    pub now: ScenarioTime,
}

impl<'a> ToolCtx<'a> {
    pub fn arg(&self, name: &str) -> Option<&serde_json::Value> {
        self.args.get(name).filter(|v| !v.is_null())
    }

    pub fn str_arg(&self, name: &str) -> OwlResult<&str> {
        self.arg(name)
            .and_then(|v| v.as_str())
            .ok_or_else(|| OwlError::invalid(format!("{name} is required and must be a string")))
    }

    pub fn opt_str_arg(&self, name: &str) -> Option<&str> {
        self.arg(name).and_then(|v| v.as_str())
    }

    pub fn f64_arg(&self, name: &str) -> OwlResult<f64> {
        self.arg(name)
            .and_then(|v| v.as_f64())
            .ok_or_else(|| OwlError::invalid(format!("{name} is required and must be a number")))
    }

    pub fn bool_arg(&self, name: &str, default: bool) -> bool {
        self.arg(name).and_then(|v| v.as_bool()).unwrap_or(default)
    }

    /// A required non-empty array of strings.
    pub fn str_list_arg(&self, name: &str) -> OwlResult<Vec<String>> {
        let items = self
            .arg(name)
            .and_then(|v| v.as_array())
            .ok_or_else(|| OwlError::invalid(format!("{name} is required and must be an array")))?;
        if items.is_empty() {
            return Err(OwlError::invalid(format!("{name} must not be empty")));
        }
        items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| OwlError::invalid(format!("{name} must contain only strings")))
            })
            .collect()
    }

    /// A position, either `[x, y]` or the id of a map feature.
    pub fn pos_arg(&self, name: &str) -> OwlResult<crate::geometry::Pos> {
        let raw = self
            .arg(name)
            .ok_or_else(|| OwlError::invalid(format!("{name} is required")))?;
        self.pos_from(raw, name)
    }

    pub fn pos_from(
        &self,
        raw: &serde_json::Value,
        what: &str,
    ) -> OwlResult<crate::geometry::Pos> {
        if let Some(id) = raw.as_str() {
            return self.seed.feature_pos(id).ok_or_else(|| {
                OwlError::invalid(format!("{what}: no map feature or unit called {id}"))
            });
        }
        if let Some(arr) = raw.as_array()
            && arr.len() == 2
            && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
        {
            return Ok(crate::geometry::Pos::new(x, y));
        }
        Err(OwlError::invalid(format!(
            "{what} must be [x, y] in km or the id of a map feature"
        )))
    }

    /// Refuse arguments the tool does not define. `raise_alert` in particular
    /// must reject a `recommendations` field rather than ignore it.
    pub fn reject_unknown_fields(&self, allowed: &[&str]) -> OwlResult<()> {
        let Some(obj) = self.args.as_object() else {
            return Ok(());
        };
        let unknown: Vec<&str> = obj
            .keys()
            .map(String::as_str)
            .filter(|k| !allowed.contains(k))
            .collect();
        if unknown.is_empty() {
            Ok(())
        } else {
            Err(OwlError::invalid(format!(
                "unknown field(s): {}. This tool accepts only: {}",
                unknown.join(", "),
                allowed.join(", ")
            )))
        }
    }

    /// Verify citations per section 6.5: the result must exist, have been
    /// produced for this same caller, and be no older than 30 scenario
    /// minutes.
    pub async fn verify_citations(&self, ids: &[String]) -> OwlResult<Vec<ToolResultRow>> {
        const MAX_AGE_MIN: f64 = 30.0;
        let mut out = Vec::new();
        for raw in ids {
            let uuid = Uuid::parse_str(raw).map_err(|_| {
                OwlError::new(
                    ErrorCode::CitationInvalid,
                    format!("{raw} is not a result_id"),
                )
            })?;
            let row = self
                .store
                .get_tool_result(uuid)
                .await
                .map_err(|e| OwlError::invalid(format!("citation lookup failed: {e}")))?
                .ok_or_else(|| {
                    OwlError::new(
                        ErrorCode::CitationInvalid,
                        format!("no tool result {raw}; cite a result you produced"),
                    )
                })?;
            if row.caller_sub != self.claims.sub {
                // Deliberately does not name the other caller.
                return Err(OwlError::new(
                    ErrorCode::CitationInvalid,
                    format!(
                        "result {raw} was produced for a different identity; \
                         re-run the tool under your own identity and cite that"
                    ),
                ));
            }
            let age = self.now.minutes_since(row.scenario_time);
            if age > MAX_AGE_MIN {
                return Err(OwlError::new(
                    ErrorCode::CitationInvalid,
                    format!(
                        "result {raw} is {age:.1} scenario minutes old (limit {MAX_AGE_MIN:.0}); re-run the tool"
                    ),
                ));
            }
            out.push(row);
        }
        Ok(out)
    }
}

/// What a tool produced: its payload plus the releasability facts the leak
/// rule needs downstream.
#[derive(Debug, Clone, Default)]
pub struct ToolOutput {
    pub payload: serde_json::Value,
    pub restricted: Vec<RestrictedRef>,
}

impl ToolOutput {
    pub fn new(payload: serde_json::Value) -> Self {
        Self {
            payload,
            restricted: Vec::new(),
        }
    }

    /// Record that this payload contained a compartmented record.
    pub fn with_restricted(mut self, refs: impl IntoIterator<Item = RestrictedRef>) -> Self {
        self.restricted.extend(refs);
        self
    }
}

impl From<serde_json::Value> for ToolOutput {
    fn from(v: serde_json::Value) -> Self {
        Self::new(v)
    }
}

/// Ties the seed to a store. Cheap to clone; one per server process.
#[derive(Clone)]
pub struct Engine {
    pub seed: &'static Seed,
    pub store: Store,
}

impl Engine {
    pub fn new(store: Store) -> Self {
        Self { seed: seed(), store }
    }

    /// Run a tool for a caller.
    ///
    /// Order matters: server role, then tool role, then the handler (which
    /// does scope and compartments). An audit row is written on every path.
    pub async fn call(
        &self,
        server: ServerId,
        tool_name: &str,
        args: serde_json::Value,
        claims: &Claims,
    ) -> OwlResult<serde_json::Value> {
        let now = self.store.now().await.unwrap_or_default();
        let qualified = format!("{}.{tool_name}", server.name());

        let result = self.run(server, tool_name, &args, claims, now).await;

        let (outcome, reason) = match &result {
            Ok(_) => (Outcome::Allowed, None),
            Err(e) => (
                Outcome::for_error(e.code),
                Some(format!("{}: {}", e.code.as_str(), e.message)),
            ),
        };
        // An audit write must never turn a successful call into a failure, but
        // it must be loud: a demo that silently stops auditing proves nothing.
        if let Err(e) = self
            .store
            .put_audit(AuditRow::new(claims, &qualified, &args, now, outcome, reason))
            .await
        {
            tracing::error!(tool = %qualified, error = %e, "audit write failed");
        }

        result
    }

    async fn run(
        &self,
        server: ServerId,
        tool_name: &str,
        args: &serde_json::Value,
        claims: &Claims,
        now: ScenarioTime,
    ) -> OwlResult<serde_json::Value> {
        // 1. Envoy already checked this in a deployment; re-checking keeps the
        //    rule testable and a directly-reached server honest.
        let envoy_role = server.envoy_role();
        if !claims.has_role(&envoy_role) {
            return Err(OwlError::forbidden_role(&[&envoy_role]));
        }

        let spec = server
            .tool(tool_name)
            .ok_or_else(|| OwlError::not_found("tool", tool_name))?;

        // 2. Per-tool role.
        spec.roles.check(claims)?;

        let world = World::load(self.seed, &self.store)
            .await
            .map_err(|e| OwlError::invalid(format!("could not read the scene: {e}")))?;
        let ctx = ToolCtx {
            world: &world,
            store: &self.store,
            claims,
            args,
            seed: self.seed,
            now,
        };

        // 3. The handler: scope, compartments and the tool's own logic.
        let output = dispatch(server, tool_name, &ctx).await?;

        // 4. Mint and store the result id every citation hangs off.
        let result_id = Uuid::new_v4();
        let mut payload = output.payload;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("result_id".into(), serde_json::json!(result_id));
            obj.insert("scenario_time".into(), serde_json::json!(now));
        }

        let compartments: BTreeSet<String> = output
            .restricted
            .iter()
            .map(|r| r.compartment.clone())
            .collect();
        let restricted_identifiers: BTreeSet<String> = output
            .restricted
            .iter()
            .flat_map(|r| {
                r.source_identifiers
                    .iter()
                    .cloned()
                    .chain(std::iter::once(r.record_id.clone()))
            })
            .collect();

        self.store
            .put_tool_result(ToolResultRow {
                result_id,
                tool: format!("{}.{tool_name}", server.name()),
                caller_sub: claims.sub.clone(),
                scenario_time: now,
                payload_hash: hash_json(&payload),
                payload: payload.clone(),
                compartments,
                restricted_identifiers,
            })
            .await
            .map_err(|e| OwlError::invalid(format!("could not store the tool result: {e}")))?;

        Ok(payload)
    }

    /// Tool list for one server, as the MCP `tools/list` response needs it.
    pub fn tool_list(&self, server: ServerId) -> Vec<serde_json::Value> {
        server
            .tools()
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": (t.schema)(),
                })
            })
            .collect()
    }
}

async fn dispatch(
    server: ServerId,
    tool: &str,
    ctx: &ToolCtx<'_>,
) -> OwlResult<ToolOutput> {
    match server {
        ServerId::Fusion => tools::fusion::call(tool, ctx).await,
        ServerId::J2Intel => tools::j2_intel::call(tool, ctx).await,
        ServerId::J3Ops => tools::j3_ops::call(tool, ctx).await,
        ServerId::J4Logistics => tools::j4_logistics::call(tool, ctx).await,
        ServerId::Maneuver => tools::maneuver::call(tool, ctx).await,
        ServerId::Fires => tools::fires::call(tool, ctx).await,
    }
}

/// Schema helper: an object with the given properties and required keys.
pub fn object_schema(
    properties: serde_json::Value,
    required: &[&str],
) -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_names_round_trip() {
        for s in ServerId::ALL {
            assert_eq!(ServerId::parse(s.name()), Some(s));
        }
        assert_eq!(ServerId::parse("mcp-nope"), None);
    }

    #[test]
    fn every_tool_name_is_unique_within_its_server() {
        for s in ServerId::ALL {
            let names: BTreeSet<_> = s.tools().iter().map(|t| t.name).collect();
            assert_eq!(names.len(), s.tools().len(), "{} has a duplicate", s.name());
            assert!(!s.tools().is_empty(), "{} has no tools", s.name());
        }
    }

    #[test]
    fn every_tool_publishes_a_usable_object_schema() {
        for s in ServerId::ALL {
            for t in s.tools() {
                let schema = (t.schema)();
                assert_eq!(schema["type"], "object", "{}.{}", s.name(), t.name);
                assert!(
                    schema.get("properties").is_some(),
                    "{}.{} has no properties",
                    s.name(),
                    t.name
                );
                assert!(
                    !t.description.is_empty(),
                    "{}.{} has no description",
                    s.name(),
                    t.name
                );
            }
        }
    }

    #[test]
    fn envoy_roles_follow_the_realm_naming() {
        assert_eq!(ServerId::Fusion.envoy_role(), "mcp-fusion-user");
        assert_eq!(ServerId::J2Intel.envoy_role(), "mcp-j2-intel-user");
        assert_eq!(ServerId::Fires.envoy_role(), "mcp-fires-user");
    }

    #[test]
    fn gateway_tool_names_match_the_registrations_live_prefix() {
        assert_eq!(
            ServerId::Fusion.gateway_tool_name("get_tracks"),
            "mcp_fusion_get_tracks"
        );
        assert_eq!(
            ServerId::J2Intel.gateway_tool_name("assess_threat"),
            "mcp_j2_intel_assess_threat"
        );
        assert_eq!(
            ServerId::Fires.gateway_tool_name("approve_fire_request"),
            "mcp_fires_approve_fire_request"
        );
    }
}
