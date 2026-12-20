use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    validate_name,
    workspace::{Item, Priority, Status, WorkspaceEntry},
    Counter, DomainError, Member, Role,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    pub name: String,
    pub purpose: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Architecture {
    pub summary: String,
    pub stack: Vec<String>,
    pub modules: Vec<Module>,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposedTask {
    pub title: String,
    pub description: String,
    pub criteria: String,
    pub deliverable: String,
    pub priority: Priority,
    pub tags: Vec<String>,
    pub tools: Vec<String>,
    pub resources: Vec<String>,
    pub depends_on: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub method: String,
    pub path: String,
    pub description: String,
    pub auth: String,
    pub request: Option<serde_json::Value>,
    pub response: serde_json::Value,
    pub errors: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub name: String,
    pub endpoints: Vec<Endpoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: Uuid,
    pub version: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub sources: Vec<Source>,
    pub architecture: Architecture,
    pub tasks: Vec<ProposedTask>,
    pub contract: Contract,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub id: Uuid,
    pub sources: Vec<Source>,
    pub architecture: Architecture,
    pub contract: Contract,
    pub version: Counter,
    pub tasks: Vec<PlanTask>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTask {
    pub id: Uuid,
    pub tools: Vec<String>,
    pub resources: Vec<String>,
    pub seen_version: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    pub available: bool,
    pub max_active: u8,
    pub tags: Vec<String>,
    pub tools: Vec<String>,
    pub resources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberCapacity {
    pub member_id: Uuid,
    pub version: Counter,
    pub capacity: Capacity,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Planning {
    pub plans: Vec<Plan>,
    pub capacities: Vec<MemberCapacity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Match {
    pub member_id: Uuid,
    pub tags: usize,
    pub active: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanningCommand {
    Publish {
        proposal: Proposal,
    },
    ReviseContract {
        plan_id: Uuid,
        expected_version: Counter,
        contract: Contract,
    },
    Acknowledge {
        plan_id: Uuid,
        task_id: Uuid,
        expected_version: Counter,
    },
    SetCapacity {
        expected_version: Option<Counter>,
        capacity: Capacity,
    },
    Assign {
        task_id: Uuid,
        member_id: Uuid,
        expected_version: Counter,
    },
}

impl PlanningCommand {
    pub fn event(&self) -> &'static str {
        match self {
            Self::Publish { .. } => "workspace.plan_published",
            Self::ReviseContract { .. } => "workspace.contract_revised",
            Self::Acknowledge { .. } => "workspace.contract_acknowledged",
            Self::SetCapacity { .. } => "workspace.capacity_updated",
            Self::Assign { .. } => "workspace.task_scheduled",
        }
    }

    pub fn allowed_for(&self, role: Role) -> bool {
        match self {
            Self::SetCapacity { .. } | Self::Acknowledge { .. } => assignable(role),
            _ => may_publish(role),
        }
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        match self {
            Self::Publish { proposal } => proposal.validate(),
            Self::ReviseContract { contract, .. } => contract.validate(),
            Self::SetCapacity { capacity, .. } => capacity.validate(),
            _ => Ok(()),
        }
    }
}

pub fn may_publish(role: Role) -> bool {
    matches!(role, Role::Host | Role::TeamLead)
}
pub fn assignable(role: Role) -> bool {
    matches!(role, Role::Host | Role::TeamLead | Role::Developer)
}

fn require(ok: bool, field: &'static str) -> Result<(), DomainError> {
    if ok {
        Ok(())
    } else {
        Err(DomainError::InvalidInput(field))
    }
}

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
}

fn labels(values: &[String], max: usize) -> bool {
    values.len() <= max
        && unique(values)
        && values.iter().all(|value| {
            !value.is_empty()
                && value.len() <= 32
                && value
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        })
}

fn unique<T: std::hash::Hash + Eq>(values: &[T]) -> bool {
    values.iter().collect::<HashSet<_>>().len() == values.len()
}

impl Architecture {
    pub fn validate(&self) -> Result<(), DomainError> {
        require(
            text(&self.summary, 1600)
                && !self.modules.is_empty()
                && self.modules.len() <= 8
                && self
                    .modules
                    .iter()
                    .all(|value| validate_name(&value.name).is_ok() && text(&value.purpose, 550))
                && !self.stack.is_empty()
                && self.stack.len() <= 6
                && self.stack.iter().all(|value| text(value, 120))
                && !self.steps.is_empty()
                && self.steps.len() <= 8
                && self.steps.iter().all(|value| text(value, 400)),
            "architecture",
        )
    }
}

pub fn validate_tasks(tasks: &[ProposedTask]) -> Result<(), DomainError> {
    require(!tasks.is_empty() && tasks.len() <= 8, "plan task count")?;
    for (idx, task) in tasks.iter().enumerate() {
        validate_name(&task.title)?;
        require(
            text(&task.description, 1000)
                && text(&task.criteria, 600)
                && text(&task.deliverable, 350)
                && !task.tags.is_empty()
                && labels(&task.tags, 8)
                && labels(&task.tools, 6)
                && labels(&task.resources, 6)
                && task.depends_on.len() <= 7
                && unique(&task.depends_on)
                && task
                    .depends_on
                    .iter()
                    .all(|&dep| dep < tasks.len() && dep != idx),
            "task plan fields",
        )?;
    }
    for index in 0..tasks.len() {
        let mut queue = tasks[index].depends_on.clone();
        let mut seen = HashSet::new();
        while let Some(dep) = queue.pop() {
            require(dep != index, "dependency cycle")?;
            if seen.insert(dep) {
                queue.extend(&tasks[dep].depends_on);
            }
        }
    }
    Ok(())
}

impl Contract {
    pub fn validate(&self) -> Result<(), DomainError> {
        validate_name(&self.name)?;
        let mut routes = HashSet::new();
        require(
            !self.endpoints.is_empty() && self.endpoints.len() <= 8,
            "contract endpoints",
        )?;
        for endpoint in &self.endpoints {
            require(
                matches!(
                    endpoint.method.as_str(),
                    "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
                ) && endpoint.path.starts_with('/')
                    && endpoint.path.len() <= 140
                    && endpoint
                        .path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/{}-_.".contains(&b))
                    && routes.insert((&endpoint.method, &endpoint.path))
                    && text(&endpoint.description, 450)
                    && text(&endpoint.auth, 120)
                    && endpoint.errors.len() <= 8
                    && unique(&endpoint.errors)
                    && endpoint.errors.iter().all(|code| (400..600).contains(code))
                    && endpoint
                        .request
                        .as_ref()
                        .is_none_or(|value| value.is_object() && value.to_string().len() <= 1000)
                    && endpoint.response.is_object()
                    && endpoint.response.to_string().len() <= 1300,
                "contract route",
            )?;
        }
        require(
            serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= 12_000),
            "contract size",
        )
    }
}

impl Proposal {
    pub fn validate(&self) -> Result<(), DomainError> {
        require(
            (1..=6).contains(&self.sources.len())
                && unique(
                    &self
                        .sources
                        .iter()
                        .map(|source| source.id)
                        .collect::<Vec<_>>(),
                ),
            "plan source blocks",
        )?;
        self.architecture.validate()?;
        validate_tasks(&self.tasks)?;
        self.contract.validate()
    }
}

impl Capacity {
    pub fn validate(&self) -> Result<(), DomainError> {
        require(
            (1..=12).contains(&self.max_active)
                && labels(&self.tags, 12)
                && labels(&self.tools, 10)
                && labels(&self.resources, 10),
            "scheduling profile",
        )
    }
}

pub fn suggest(
    task_id: Uuid,
    entries: &[WorkspaceEntry],
    members: &[Member],
    planning: &Planning,
) -> Vec<Match> {
    let Some(entry) = entries
        .iter()
        .find(|item| item.id == task_id && !item.deleted)
    else {
        return vec![];
    };
    let Item::Task { details, status } = &entry.item else {
        return vec![];
    };
    if !matches!(status, Status::Backlog | Status::Planning | Status::Ready)
        || !details.dependencies.iter().all(|dependency| {
            entries.iter().any(|item| {
                item.id == *dependency
                    && !item.deleted
                    && matches!(
                        item.item,
                        Item::Task {
                            status: Status::Done,
                            ..
                        }
                    )
            })
        })
    {
        return vec![];
    }
    let requirements = planning
        .plans
        .iter()
        .flat_map(|plan| &plan.tasks)
        .find(|task| task.id == task_id);
    let mut active = HashMap::new();
    for item in entries
        .iter()
        .filter(|item| !item.deleted && item.id != task_id)
    {
        if let Item::Task { details, status } = &item.item {
            if *status != Status::Done {
                if let Some(member) = details.assignee {
                    *active.entry(member).or_insert(0) += 1;
                }
            }
        }
    }
    let mut matches: Vec<_> = planning
        .capacities
        .iter()
        .filter_map(|profile| {
            let capacity = &profile.capacity;
            let count = *active.get(&profile.member_id).unwrap_or(&0);
            if details.assignee == Some(profile.member_id)
                || !capacity.available
                || count >= capacity.max_active as usize
                || !members.iter().any(|member| {
                    member.id == profile.member_id && !member.revoked && assignable(member.role)
                })
            {
                return None;
            }
            let tags = details
                .tags
                .iter()
                .filter(|tag| capacity.tags.contains(tag))
                .count();
            if tags != details.tags.len()
                || requirements.is_some_and(|required| {
                    !required
                        .tools
                        .iter()
                        .all(|value| capacity.tools.contains(value))
                        || !required
                            .resources
                            .iter()
                            .all(|value| capacity.resources.contains(value))
                })
            {
                return None;
            }
            Some(Match {
                member_id: profile.member_id,
                tags,
                active: count,
                limit: capacity.max_active as usize,
            })
        })
        .collect();
    matches.sort_by(|a, b| {
        (a.active * b.limit)
            .cmp(&(b.active * a.limit))
            .then_with(|| a.member_id.cmp(&b.member_id))
    });
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::TaskDetails;

    #[test]
    fn scheduler_filters_capabilities_and_orders_live_candidates_by_load_and_id() {
        let members: Vec<_> = (1..=7)
            .map(|number| Member {
                id: Uuid::from_u128(number),
                display_name: format!("Member {number}"),
                role: Role::Developer,
                revoked: number == 7,
                version: Counter::ONE,
            })
            .collect();
        let task = |number, assignee, status| WorkspaceEntry {
            id: Uuid::from_u128(number),
            version: Counter::ONE,
            deleted: false,
            last_actor: members[0].id,
            last_action: "workspace.task_created".into(),
            item: Item::Task {
                status,
                details: TaskDetails {
                    title: "Notes".into(),
                    description: String::new(),
                    criteria: String::new(),
                    priority: Priority::High,
                    tags: vec!["backend".into(), "storage".into()],
                    assignee,
                    dependencies: vec![],
                    idea: None,
                },
            },
        };
        let entries = [
            task(8, None, Status::Backlog),
            task(9, Some(members[0].id), Status::Backlog),
            task(10, Some(members[3].id), Status::InProgress),
            task(11, Some(members[1].id), Status::Done),
        ];
        let task_id = entries[0].id;
        let fixture: Plan = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(), "sources": [], "architecture": { "summary": "", "stack": [], "modules": [], "steps": [] },
            "contract": { "name": "", "endpoints": [] }, "version": "1",
            "tasks": [{ "id": task_id, "tools": ["rust"], "resources": ["sqlite"], "seen_version": "1" }]
        })).unwrap();
        let mut planning = Planning {
            plans: vec![fixture],
            capacities: members
                .iter()
                .rev()
                .map(|member| MemberCapacity {
                    member_id: member.id,
                    version: Counter::ONE,
                    capacity: Capacity {
                        available: true,
                        max_active: 2,
                        tags: vec!["backend".into(), "storage".into()],
                        tools: vec!["rust".into()],
                        resources: vec!["sqlite".into()],
                    },
                })
                .collect(),
        };
        for profile in &mut planning.capacities {
            match profile.member_id.as_u128() {
                4 => profile.capacity.max_active = 1,
                5 => profile.capacity.resources.clear(),
                6 => {
                    profile.capacity.tags.pop();
                }
                _ => {}
            }
        }
        let matches = suggest(task_id, &entries, &members, &planning);
        let ids: Vec<_> = matches
            .iter()
            .map(|candidate| candidate.member_id)
            .collect();
        assert_eq!(ids, [members[1].id, members[2].id, members[0].id]);
        assert_eq!(
            (matches[0].tags, matches[0].active, matches[2].active),
            (2, 0, 1)
        );
    }
}
