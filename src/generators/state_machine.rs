//! State machine generator
//!
//! Generates Rust state machine implementations from hook definitions.
//! Creates type-safe state transitions with role-based access control.

use super::{
    build_generated_path, build_subdirectory_mod, GenerateError, GeneratedOutput, Generator,
};
use crate::ast::hook::{Hook, StateMachine};
use crate::resolver::ResolvedSchema;
use crate::utils::{to_pascal_case, to_snake_case};
use std::fmt::Write;
use std::path::PathBuf;

/// Generates state machine implementations from hook definitions
pub struct StateMachineGenerator {
    /// Group generated files by model/domain
    group_by_domain: bool,
}

impl StateMachineGenerator {
    pub fn new() -> Self {
        Self {
            group_by_domain: false, // Keep flat - only one file per entity
        }
    }

    /// Set whether to group files by domain
    pub fn with_group_by_domain(mut self, group: bool) -> Self {
        self.group_by_domain = group;
        self
    }

    /// Generate state enum
    fn generate_state_enum(&self, hook: &Hook, sm: &StateMachine) -> Result<String, GenerateError> {
        let mut output = String::new();
        let name = &hook.type_prefix();

        writeln!(output, "use serde::{{Deserialize, Serialize}};").unwrap();
        writeln!(output, "use std::str::FromStr;").unwrap();
        writeln!(output).unwrap();

        // State enum
        writeln!(output, "/// States for `{}` workflow", name).unwrap();
        writeln!(
            output,
            "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]"
        )
        .unwrap();
        writeln!(output, "#[serde(rename_all = \"snake_case\")]").unwrap();
        writeln!(output, "pub enum {}State {{", name).unwrap();

        for state in &sm.states {
            let variant_name = to_pascal_case(&state.name);
            if state.initial {
                writeln!(output, "    /// Initial state").unwrap();
            }
            if state.final_state {
                writeln!(output, "    /// Final state").unwrap();
            }
            writeln!(output, "    {},", variant_name).unwrap();
        }

        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // Default implementation (initial state)
        if let Some(initial) = sm.initial_state() {
            writeln!(output, "impl Default for {}State {{", name).unwrap();
            writeln!(output, "    fn default() -> Self {{").unwrap();
            writeln!(output, "        Self::{}", to_pascal_case(&initial.name)).unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output, "}}").unwrap();
            writeln!(output).unwrap();
        }

        // Display implementation
        writeln!(output, "impl std::fmt::Display for {}State {{", name).unwrap();
        writeln!(
            output,
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
        )
        .unwrap();
        writeln!(output, "        match self {{").unwrap();
        for state in &sm.states {
            writeln!(
                output,
                "            Self::{} => write!(f, \"{}\"),",
                to_pascal_case(&state.name),
                state.name
            )
            .unwrap();
        }
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // FromStr implementation
        writeln!(output, "impl FromStr for {}State {{", name).unwrap();
        writeln!(output, "    type Err = StateMachineError;").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "    fn from_str(s: &str) -> Result<Self, Self::Err> {{"
        )
        .unwrap();
        writeln!(output, "        match s.to_lowercase().as_str() {{").unwrap();
        for state in &sm.states {
            writeln!(
                output,
                "            \"{}\" => Ok(Self::{}),",
                state.name.to_lowercase(),
                to_pascal_case(&state.name)
            )
            .unwrap();
        }
        writeln!(
            output,
            "            _ => Err(StateMachineError::InvalidState(s.to_string())),"
        )
        .unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // State methods
        writeln!(output, "impl {}State {{", name).unwrap();
        writeln!(output, "    /// Check if this is the initial state").unwrap();
        writeln!(output, "    pub fn is_initial(&self) -> bool {{").unwrap();
        if let Some(initial) = sm.initial_state() {
            writeln!(
                output,
                "        matches!(self, Self::{})",
                to_pascal_case(&initial.name)
            )
            .unwrap();
        } else {
            writeln!(output, "        false").unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    /// Check if this is a final state").unwrap();
        writeln!(output, "    pub fn is_final(&self) -> bool {{").unwrap();
        let final_states: Vec<_> = sm.states.iter().filter(|s| s.final_state).collect();
        if final_states.is_empty() {
            writeln!(output, "        false").unwrap();
        } else {
            writeln!(
                output,
                "        matches!(self, {})",
                final_states
                    .iter()
                    .map(|s| format!("Self::{}", to_pascal_case(&s.name)))
                    .collect::<Vec<_>>()
                    .join(" | ")
            )
            .unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    /// Get all possible states").unwrap();
        writeln!(output, "    pub fn all() -> Vec<Self> {{").unwrap();
        writeln!(output, "        vec![").unwrap();
        for state in &sm.states {
            writeln!(output, "            Self::{},", to_pascal_case(&state.name)).unwrap();
        }
        writeln!(output, "        ]").unwrap();
        writeln!(output, "    }}").unwrap();

        writeln!(output, "}}").unwrap();

        Ok(output)
    }

    /// Generate transition enum
    fn generate_transition_enum(
        &self,
        hook: &Hook,
        sm: &StateMachine,
    ) -> Result<String, GenerateError> {
        let mut output = String::new();
        let name = &hook.type_prefix();

        // Transition enum
        writeln!(output, "/// Transitions for `{}` workflow", name).unwrap();
        writeln!(
            output,
            "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]"
        )
        .unwrap();
        writeln!(output, "#[serde(rename_all = \"snake_case\")]").unwrap();
        writeln!(output, "pub enum {}Transition {{", name).unwrap();

        for transition in &sm.transitions {
            let variant_name = to_pascal_case(&transition.name);
            writeln!(
                output,
                "    /// `{}` -> `{}`",
                transition.from.join(", "),
                transition.to
            )
            .unwrap();
            writeln!(output, "    {},", variant_name).unwrap();
        }

        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // Display implementation
        writeln!(output, "impl std::fmt::Display for {}Transition {{", name).unwrap();
        writeln!(
            output,
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{"
        )
        .unwrap();
        writeln!(output, "        match self {{").unwrap();
        for transition in &sm.transitions {
            writeln!(
                output,
                "            Self::{} => write!(f, \"{}\"),",
                to_pascal_case(&transition.name),
                transition.name
            )
            .unwrap();
        }
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // FromStr implementation
        writeln!(output, "impl FromStr for {}Transition {{", name).unwrap();
        writeln!(output, "    type Err = StateMachineError;").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "    fn from_str(s: &str) -> Result<Self, Self::Err> {{"
        )
        .unwrap();
        writeln!(output, "        match s.to_lowercase().as_str() {{").unwrap();
        for transition in &sm.transitions {
            writeln!(
                output,
                "            \"{}\" => Ok(Self::{}),",
                transition.name.to_lowercase(),
                to_pascal_case(&transition.name)
            )
            .unwrap();
        }
        writeln!(
            output,
            "            _ => Err(StateMachineError::InvalidTransition(s.to_string())),"
        )
        .unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // Transition methods
        writeln!(output, "impl {}Transition {{", name).unwrap();
        writeln!(output, "    /// Get the target state of this transition").unwrap();
        if sm.is_nullable() {
            // Nullable machine: a transition ending to the null boundary
            // targets no state — it clears the field.
            writeln!(
                output,
                "    pub fn target_state(&self) -> Option<{}State> {{",
                name
            )
            .unwrap();
            writeln!(output, "        match self {{").unwrap();
            for transition in &sm.transitions {
                if transition.to == crate::ast::NULL_STATE {
                    writeln!(
                        output,
                        "            Self::{} => None,",
                        to_pascal_case(&transition.name)
                    )
                    .unwrap();
                } else {
                    writeln!(
                        output,
                        "            Self::{} => Some({}State::{}),",
                        to_pascal_case(&transition.name),
                        name,
                        to_pascal_case(&transition.to)
                    )
                    .unwrap();
                }
            }
            writeln!(output, "        }}").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        } else {
            writeln!(output, "    pub fn target_state(&self) -> {}State {{", name).unwrap();
            writeln!(output, "        match self {{").unwrap();
            for transition in &sm.transitions {
                writeln!(
                    output,
                    "            Self::{} => {}State::{},",
                    to_pascal_case(&transition.name),
                    name,
                    to_pascal_case(&transition.to)
                )
                .unwrap();
            }
            writeln!(output, "        }}").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        writeln!(output, "    /// Get all transitions").unwrap();
        writeln!(output, "    pub fn all() -> Vec<Self> {{").unwrap();
        writeln!(output, "        vec![").unwrap();
        for transition in &sm.transitions {
            writeln!(
                output,
                "            Self::{},",
                to_pascal_case(&transition.name)
            )
            .unwrap();
        }
        writeln!(output, "        ]").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    /// Get allowed roles for this transition").unwrap();
        writeln!(
            output,
            "    pub fn allowed_roles(&self) -> &'static [&'static str] {{"
        )
        .unwrap();
        writeln!(output, "        match self {{").unwrap();
        for transition in &sm.transitions {
            if transition.allowed_roles.is_empty() {
                writeln!(
                    output,
                    "            Self::{} => &[],",
                    to_pascal_case(&transition.name)
                )
                .unwrap();
            } else {
                writeln!(
                    output,
                    "            Self::{} => &[{}],",
                    to_pascal_case(&transition.name),
                    transition
                        .allowed_roles
                        .iter()
                        .map(|r| format!("\"{}\"", r))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .unwrap();
            }
        }
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();

        writeln!(output, "}}").unwrap();

        Ok(output)
    }

    /// Generate state machine struct
    fn generate_state_machine_struct(
        &self,
        hook: &Hook,
        sm: &StateMachine,
    ) -> Result<String, GenerateError> {
        let mut output = String::new();
        let name = &hook.type_prefix();

        // Import StateMachineError from the parent module (defined once in mod.rs)
        writeln!(output, "use super::StateMachineError;").unwrap();
        writeln!(output).unwrap();

        // State machine struct
        let nullable = sm.is_nullable();
        writeln!(output, "/// State machine for `{}` workflow", name).unwrap();
        writeln!(output, "#[derive(Debug, Clone)]").unwrap();
        writeln!(output, "pub struct {}StateMachine {{", name).unwrap();
        if nullable {
            writeln!(output, "    current_state: Option<{}State>,", name).unwrap();
        } else {
            writeln!(output, "    current_state: {}State,", name).unwrap();
        }
        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // Implementation
        writeln!(output, "impl {}StateMachine {{", name).unwrap();
        if nullable {
            writeln!(
                output,
                "    /// Create a new state machine at the null boundary — a nullable"
            )
            .unwrap();
            writeln!(
                output,
                "    /// state field starts unset; the arm verb enters from here."
            )
            .unwrap();
        } else {
            writeln!(
                output,
                "    /// Create a new state machine with initial state"
            )
            .unwrap();
        }
        writeln!(output, "    pub fn new() -> Self {{").unwrap();
        writeln!(output, "        Self {{").unwrap();
        if nullable {
            writeln!(output, "            current_state: None,").unwrap();
        } else {
            writeln!(
                output,
                "            current_state: {}State::default(),",
                name
            )
            .unwrap();
        }
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    /// Create from an existing state").unwrap();
        writeln!(
            output,
            "    pub fn from_state(state: {}State) -> Self {{",
            name
        )
        .unwrap();
        if nullable {
            writeln!(output, "        Self {{ current_state: Some(state) }}").unwrap();
        } else {
            writeln!(output, "        Self {{ current_state: state }}").unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        if nullable {
            writeln!(output, "    /// Create from the field's current value — `None`").unwrap();
            writeln!(output, "    /// is the null boundary the verbs arm from and end to.").unwrap();
            writeln!(
                output,
                "    pub fn from_opt_state(state: Option<{}State>) -> Self {{",
                name
            )
            .unwrap();
            writeln!(output, "        Self {{ current_state: state }}").unwrap();
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        writeln!(output, "    /// Get the current state").unwrap();
        if nullable {
            writeln!(
                output,
                "    pub fn current_state(&self) -> Option<{}State> {{",
                name
            )
            .unwrap();
        } else {
            writeln!(
                output,
                "    pub fn current_state(&self) -> {}State {{",
                name
            )
            .unwrap();
        }
        writeln!(output, "        self.current_state").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Determine which final states have NO outgoing transitions (truly terminal). A wildcard
        // edge leaves every state, a final one included.
        let states_with_outgoing: std::collections::HashSet<&str> =
            sm.transitions.iter().flat_map(|t| sm.sources(t)).collect();
        let terminal_states: Vec<_> = sm
            .states
            .iter()
            .filter(|s| {
                s.final_state && !states_with_outgoing.contains(s.name.as_str()) && s.name != "*"
            })
            .collect();

        // Can transition check
        writeln!(
            output,
            "    /// Check if a transition is allowed from the current state"
        )
        .unwrap();
        writeln!(
            output,
            "    pub fn can_transition(&self, transition: {}Transition) -> bool {{",
            name
        )
        .unwrap();
        // Only add is_final guard if there are truly terminal states (final + no outgoing transitions)
        if !terminal_states.is_empty() {
            let terminal_match = terminal_states
                .iter()
                .map(|s| {
                    if nullable {
                        format!("Some({}State::{})", name, to_pascal_case(&s.name))
                    } else {
                        format!("{}State::{}", name, to_pascal_case(&s.name))
                    }
                })
                .collect::<Vec<_>>()
                .join(" | ");
            writeln!(
                output,
                "        if matches!(self.current_state, {}) {{",
                terminal_match
            )
            .unwrap();
            writeln!(output, "            return false;").unwrap();
            writeln!(output, "        }}").unwrap();
            writeln!(output).unwrap();
        }
        writeln!(output, "        match (self.current_state, transition) {{").unwrap();

        for transition in &sm.transitions {
            let trans_variant = to_pascal_case(&transition.name);
            for from_state in &transition.from {
                if from_state == "*" {
                    // Wildcard: allowed from every state, a final one included
                    writeln!(
                        output,
                        "            (_, {}Transition::{}) => true,",
                        name, trans_variant
                    )
                    .unwrap();
                } else if from_state == crate::ast::NULL_STATE {
                    // Null boundary: the field is unset.
                    writeln!(
                        output,
                        "            (None, {}Transition::{}) => true,",
                        name, trans_variant
                    )
                    .unwrap();
                } else if nullable {
                    writeln!(
                        output,
                        "            (Some({}State::{}), {}Transition::{}) => true,",
                        name,
                        to_pascal_case(from_state),
                        name,
                        trans_variant
                    )
                    .unwrap();
                } else {
                    writeln!(
                        output,
                        "            ({}State::{}, {}Transition::{}) => true,",
                        name,
                        to_pascal_case(from_state),
                        name,
                        trans_variant
                    )
                    .unwrap();
                }
            }
        }

        // A wildcard arm per transition already matches every pair; a fallback
        // would be unreachable.
        let every_transition_is_wildcard = sm.transitions.iter().all(|t| t.from.iter().any(|f| f == "*"));
        if !every_transition_is_wildcard {
            writeln!(output, "            _ => false,").unwrap();
        }
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Can transition with role check
        writeln!(
            output,
            "    /// Check if a transition is allowed for a given role"
        )
        .unwrap();
        writeln!(output, "    pub fn can_transition_with_role(&self, transition: {}Transition, role: &str) -> bool {{", name).unwrap();
        writeln!(output, "        if !self.can_transition(transition) {{").unwrap();
        writeln!(output, "            return false;").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "        let allowed_roles = transition.allowed_roles();"
        )
        .unwrap();
        writeln!(output, "        if allowed_roles.is_empty() {{").unwrap();
        writeln!(output, "            return true; // No role restriction").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "        allowed_roles.iter().any(|r| *r == role || *r == \"*\")"
        )
        .unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Apply transition
        writeln!(
            output,
            "    /// Apply a transition, returning the new state"
        )
        .unwrap();
        if nullable {
            writeln!(
                output,
                "    pub fn transition(&mut self, transition: {}Transition) -> Result<Option<{}State>, StateMachineError> {{",
                name, name
            ).unwrap();
        } else {
            writeln!(
                output,
                "    pub fn transition(&mut self, transition: {}Transition) -> Result<{}State, StateMachineError> {{",
                name, name
            ).unwrap();
        }
        writeln!(output, "        if !self.can_transition(transition) {{").unwrap();
        writeln!(
            output,
            "            return Err(StateMachineError::TransitionNotAllowed {{"
        )
        .unwrap();
        writeln!(
            output,
            "                transition: transition.to_string(),"
        )
        .unwrap();
        if nullable {
            writeln!(
                output,
                "                from: self.current_state.map(|s| s.to_string()).unwrap_or_else(|| \"null\".to_string()),"
            )
            .unwrap();
        } else {
            writeln!(
                output,
                "                from: self.current_state.to_string(),"
            )
            .unwrap();
        }
        writeln!(output, "            }});").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "        self.current_state = transition.target_state();"
        )
        .unwrap();
        writeln!(output, "        Ok(self.current_state)").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Apply transition with role
        writeln!(output, "    /// Apply a transition with role check").unwrap();
        if nullable {
            writeln!(
                output,
                "    pub fn transition_with_role(&mut self, transition: {}Transition, role: &str) -> Result<Option<{}State>, StateMachineError> {{",
                name, name
            ).unwrap();
        } else {
            writeln!(
                output,
                "    pub fn transition_with_role(&mut self, transition: {}Transition, role: &str) -> Result<{}State, StateMachineError> {{",
                name, name
            ).unwrap();
        }
        writeln!(output, "        // Check basic transition validity first").unwrap();
        writeln!(output, "        if !self.can_transition(transition) {{").unwrap();
        writeln!(
            output,
            "            return Err(StateMachineError::TransitionNotAllowed {{"
        )
        .unwrap();
        writeln!(
            output,
            "                transition: transition.to_string(),"
        )
        .unwrap();
        if nullable {
            writeln!(
                output,
                "                from: self.current_state.map(|s| s.to_string()).unwrap_or_else(|| \"null\".to_string()),"
            )
            .unwrap();
        } else {
            writeln!(
                output,
                "                from: self.current_state.to_string(),"
            )
            .unwrap();
        }
        writeln!(output, "            }});").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output).unwrap();
        writeln!(output, "        // Check role authorization").unwrap();
        writeln!(
            output,
            "        if !self.can_transition_with_role(transition, role) {{"
        )
        .unwrap();
        writeln!(
            output,
            "            return Err(StateMachineError::RoleNotAuthorized {{"
        )
        .unwrap();
        writeln!(output, "                role: role.to_string(),").unwrap();
        writeln!(
            output,
            "                transition: transition.to_string(),"
        )
        .unwrap();
        writeln!(output, "            }});").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output).unwrap();
        writeln!(
            output,
            "        self.current_state = transition.target_state();"
        )
        .unwrap();
        writeln!(output, "        Ok(self.current_state)").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Get available transitions
        writeln!(
            output,
            "    /// Get all available transitions from the current state"
        )
        .unwrap();
        writeln!(
            output,
            "    pub fn available_transitions(&self) -> Vec<{}Transition> {{",
            name
        )
        .unwrap();
        writeln!(output, "        {}Transition::all()", name).unwrap();
        writeln!(output, "            .into_iter()").unwrap();
        writeln!(output, "            .filter(|t| self.can_transition(*t))").unwrap();
        writeln!(output, "            .collect()").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Get available transitions for role
        writeln!(
            output,
            "    /// Get all available transitions for a given role"
        )
        .unwrap();
        writeln!(
            output,
            "    pub fn available_transitions_for_role(&self, role: &str) -> Vec<{}Transition> {{",
            name
        )
        .unwrap();
        writeln!(output, "        {}Transition::all()", name).unwrap();
        writeln!(output, "            .into_iter()").unwrap();
        writeln!(
            output,
            "            .filter(|t| self.can_transition_with_role(*t, role))"
        )
        .unwrap();
        writeln!(output, "            .collect()").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Direct state transition (for entity transition_to method)
        writeln!(
            output,
            "    /// Attempt to transition directly to a target state."
        )
        .unwrap();
        writeln!(output, "    ///").unwrap();
        writeln!(
            output,
            "    /// Finds any transition that leads to the target state and applies it."
        )
        .unwrap();
        writeln!(
            output,
            "    /// Returns Err if no valid transition leads from current state to target."
        )
        .unwrap();
        if nullable {
            writeln!(
                output,
                "    pub fn transition_to_state(&mut self, target: Option<{name}State>) -> Result<Option<{name}State>, StateMachineError> {{",
                name = name
            ).unwrap();
        } else {
            writeln!(
                output,
                "    pub fn transition_to_state(&mut self, target: {name}State) -> Result<{name}State, StateMachineError> {{",
                name = name
            ).unwrap();
        }
        writeln!(
            output,
            "        let valid = {name}Transition::all().into_iter()",
            name = name
        )
        .unwrap();
        writeln!(output, "            .filter(|t| self.can_transition(*t))").unwrap();
        writeln!(output, "            .find(|t| t.target_state() == target);").unwrap();
        writeln!(output, "        match valid {{").unwrap();
        writeln!(output, "            Some(t) => self.transition(t),").unwrap();
        writeln!(
            output,
            "            None => Err(StateMachineError::TransitionNotAllowed {{"
        )
        .unwrap();
        if nullable {
            writeln!(
                output,
                "                transition: target.map(|t| t.to_string()).unwrap_or_else(|| \"null\".to_string()),"
            )
            .unwrap();
            writeln!(
                output,
                "                from: self.current_state.map(|s| s.to_string()).unwrap_or_else(|| \"null\".to_string()),"
            )
            .unwrap();
        } else {
            writeln!(output, "                transition: target.to_string(),").unwrap();
            writeln!(
                output,
                "                from: self.current_state.to_string(),"
            )
            .unwrap();
        }
        writeln!(output, "            }}),").unwrap();
        writeln!(output, "        }}").unwrap();
        writeln!(output, "    }}").unwrap();

        writeln!(output, "}}").unwrap();
        writeln!(output).unwrap();

        // Default implementation
        writeln!(output, "impl Default for {}StateMachine {{", name).unwrap();
        writeln!(output, "    fn default() -> Self {{").unwrap();
        writeln!(output, "        Self::new()").unwrap();
        writeln!(output, "    }}").unwrap();
        writeln!(output, "}}").unwrap();

        Ok(output)
    }

    /// Generate complete state machine file
    fn generate_hook_state_machine(&self, hook: &Hook) -> Result<String, GenerateError> {
        let sm = match &hook.state_machine {
            Some(sm) => sm,
            None => return Ok(String::new()), // No state machine defined
        };

        let mut output = String::new();
        let name = &hook.type_prefix();

        // Header
        writeln!(output, "//! State machine for `{}` workflow", name).unwrap();
        writeln!(output, "//!").unwrap();
        writeln!(output, "//! Generated by metaphor-schema").unwrap();
        writeln!(output).unwrap();

        // Generate state enum
        let state_enum = self.generate_state_enum(hook, sm)?;
        output.push_str(&state_enum);
        writeln!(output).unwrap();

        // Generate transition enum
        let transition_enum = self.generate_transition_enum(hook, sm)?;
        output.push_str(&transition_enum);
        writeln!(output).unwrap();

        // Generate state machine struct
        let sm_struct = self.generate_state_machine_struct(hook, sm)?;
        output.push_str(&sm_struct);

        // Generate tests
        writeln!(output).unwrap();
        self.generate_tests(&mut output, hook, sm)?;

        Ok(output)
    }

    /// Generate unit tests
    fn generate_tests(
        &self,
        output: &mut String,
        hook: &Hook,
        sm: &StateMachine,
    ) -> Result<(), GenerateError> {
        let name = &hook.type_prefix();
        let nullable = sm.is_nullable();

        writeln!(output, "#[cfg(test)]").unwrap();
        writeln!(output, "mod tests {{").unwrap();
        writeln!(output, "    use super::*;").unwrap();
        writeln!(output).unwrap();

        // Test initial state
        writeln!(output, "    #[test]").unwrap();
        writeln!(output, "    fn test_initial_state() {{").unwrap();
        writeln!(output, "        let sm = {}StateMachine::new();", name).unwrap();
        if nullable {
            // A nullable machine starts at the null boundary, not at the
            // declared initial state (the arm verb enters) — nothing is
            // initial at NULL.
            writeln!(output, "        assert_eq!(sm.current_state(), None);").unwrap();
        } else if let Some(initial) = sm.initial_state() {
            writeln!(
                output,
                "        assert_eq!(sm.current_state(), {}State::{});",
                name,
                to_pascal_case(&initial.name)
            )
            .unwrap();
            writeln!(output, "        assert!(sm.current_state().is_initial());").unwrap();
        } else {
            writeln!(output, "        assert!(sm.current_state().is_initial());").unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Test valid transitions
        if !sm.transitions.is_empty() {
            let first_transition = &sm.transitions[0];
            let wildcard = "*".to_string();
            let from_state = first_transition.from.first().unwrap_or(&wildcard);

            writeln!(output, "    #[test]").unwrap();
            writeln!(output, "    fn test_valid_transition() {{").unwrap();

            if from_state == "*" || from_state == crate::ast::NULL_STATE {
                // Wildcard or the null boundary: a fresh machine sits there.
                writeln!(output, "        let mut sm = {}StateMachine::new();", name).unwrap();
            } else {
                writeln!(
                    output,
                    "        let mut sm = {}StateMachine::from_state({}State::{});",
                    name,
                    name,
                    to_pascal_case(from_state)
                )
                .unwrap();
            }

            writeln!(
                output,
                "        assert!(sm.can_transition({}Transition::{}));",
                name,
                to_pascal_case(&first_transition.name)
            )
            .unwrap();

            writeln!(
                output,
                "        let result = sm.transition({}Transition::{});",
                name,
                to_pascal_case(&first_transition.name)
            )
            .unwrap();
            writeln!(output, "        assert!(result.is_ok());").unwrap();
            if nullable && first_transition.to == crate::ast::NULL_STATE {
                writeln!(output, "        assert_eq!(sm.current_state(), None);").unwrap();
            } else if nullable {
                writeln!(
                    output,
                    "        assert_eq!(sm.current_state(), Some({}State::{}));",
                    name,
                    to_pascal_case(&first_transition.to)
                )
                .unwrap();
            } else {
                writeln!(
                    output,
                    "        assert_eq!(sm.current_state(), {}State::{});",
                    name,
                    to_pascal_case(&first_transition.to)
                )
                .unwrap();
            }
            writeln!(output, "    }}").unwrap();
            writeln!(output).unwrap();
        }

        // Test invalid transition
        // Find a (state, transition) pair that is NOT allowed
        writeln!(output, "    #[test]").unwrap();
        writeln!(output, "    fn test_invalid_transition() {{").unwrap();

        // Strategy: find a state + transition combo where the transition's `from` does not include that state
        let mut found_invalid = false;
        'outer: for state in &sm.states {
            for transition in &sm.transitions {
                let is_valid = transition.from.iter().any(|f| f == &state.name || f == "*");
                if !is_valid {
                    writeln!(
                        output,
                        "        let mut sm = {}StateMachine::from_state({}State::{});",
                        name,
                        name,
                        to_pascal_case(&state.name)
                    )
                    .unwrap();
                    writeln!(
                        output,
                        "        // {} is not valid from {} state",
                        to_pascal_case(&transition.name),
                        to_pascal_case(&state.name)
                    )
                    .unwrap();
                    writeln!(
                        output,
                        "        let result = sm.transition({}Transition::{});",
                        name,
                        to_pascal_case(&transition.name)
                    )
                    .unwrap();
                    writeln!(output, "        assert!(result.is_err());").unwrap();
                    found_invalid = true;
                    break 'outer;
                }
            }
        }
        if !found_invalid {
            writeln!(
                output,
                "        // All transitions are valid from all states (wildcard), test passes"
            )
            .unwrap();
            writeln!(output, "        assert!(true);").unwrap();
        }

        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Test state enum parsing
        writeln!(output, "    #[test]").unwrap();
        writeln!(output, "    fn test_state_parsing() {{").unwrap();
        if let Some(state) = sm.states.first() {
            writeln!(
                output,
                "        let state: {}State = \"{}\".parse().unwrap();",
                name,
                state.name.to_lowercase()
            )
            .unwrap();
            writeln!(
                output,
                "        assert_eq!(state, {}State::{});",
                name,
                to_pascal_case(&state.name)
            )
            .unwrap();
        }
        writeln!(output, "    }}").unwrap();
        writeln!(output).unwrap();

        // Test available transitions
        writeln!(output, "    #[test]").unwrap();
        writeln!(output, "    fn test_available_transitions() {{").unwrap();
        writeln!(output, "        let sm = {}StateMachine::new();", name).unwrap();
        writeln!(
            output,
            "        let available = sm.available_transitions();"
        )
        .unwrap();
        writeln!(
            output,
            "        // Should have at least some transitions available from initial state"
        )
        .unwrap();
        if nullable {
            writeln!(
                output,
                "        assert!(!available.is_empty() || sm.current_state().map_or(false, |s| s.is_final()));"
            )
            .unwrap();
        } else {
            writeln!(
                output,
                "        assert!(!available.is_empty() || sm.current_state().is_final());"
            )
            .unwrap();
        }
        writeln!(output, "    }}").unwrap();

        writeln!(output, "}}").unwrap();

        Ok(())
    }
}

impl Default for StateMachineGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl Generator for StateMachineGenerator {
    fn generate(&self, schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError> {
        let mut output = GeneratedOutput::new();

        // Generate state machines for each hook with state machine
        for hook in &schema.schema.hooks {
            self.generate_hook_file(&mut output, hook)?;
        }

        // Generate mod.rs if we have any state machines
        let hooks_with_sm: Vec<_> = schema
            .schema
            .hooks
            .iter()
            .filter(|h| h.state_machine.is_some())
            .collect();

        if hooks_with_sm.is_empty() {
            return Ok(output);
        }

        let mod_content = generate_state_machine_mod(&hooks_with_sm, self.group_by_domain);
        output.add_file(
            PathBuf::from("src/domain/state_machine/mod.rs"),
            mod_content,
        );

        Ok(output)
    }

    fn name(&self) -> &'static str {
        "state_machine"
    }
}

impl StateMachineGenerator {
    /// Generate a hook file if it has a state machine
    fn generate_hook_file(
        &self,
        output: &mut GeneratedOutput,
        hook: &Hook,
    ) -> Result<(), GenerateError> {
        if hook.state_machine.is_none() {
            return Ok(());
        }

        let content = self.generate_hook_state_machine(hook)?;
        if content.is_empty() {
            return Ok(());
        }

        let file_name = format!("{}_state_machine.rs", to_snake_case(&hook.name));
        let path = build_generated_path(
            "src/domain/state_machine",
            &hook.name,
            &file_name,
            self.group_by_domain,
        );
        output.add_file(path, content);

        // Generate subdirectory mod.rs if grouping by domain
        if self.group_by_domain {
            let mod_path = PathBuf::from(format!(
                "src/domain/state_machine/{}/mod.rs",
                to_snake_case(&hook.name)
            ));
            let sub_mod_content = build_subdirectory_mod(&hook.name, &file_name.replace(".rs", ""));
            output.add_file(mod_path, sub_mod_content);
        }

        Ok(())
    }
}

/// Generate mod.rs content for state machines
fn generate_state_machine_mod(hooks: &[&Hook], group_by_domain: bool) -> String {
    let mut mod_content = String::new();

    // Module declarations
    for hook in hooks {
        let snake = to_snake_case(&hook.name);
        if group_by_domain {
            writeln!(mod_content, "mod {};", snake).unwrap();
        } else {
            writeln!(mod_content, "mod {}_state_machine;", snake).unwrap();
        }
    }
    writeln!(mod_content).unwrap();

    // StateMachineError is defined ONCE here in mod.rs, shared by all entity state machine files
    writeln!(
        mod_content,
        "/// Shared error type for all state machines in this module"
    )
    .unwrap();
    writeln!(mod_content, "#[derive(Debug, Clone, thiserror::Error)]").unwrap();
    writeln!(mod_content, "pub enum StateMachineError {{").unwrap();
    writeln!(mod_content, "    #[error(\"Invalid state: {{0}}\")]").unwrap();
    writeln!(mod_content, "    InvalidState(String),").unwrap();
    writeln!(mod_content).unwrap();
    writeln!(mod_content, "    #[error(\"Invalid transition: {{0}}\")]").unwrap();
    writeln!(mod_content, "    InvalidTransition(String),").unwrap();
    writeln!(mod_content).unwrap();
    writeln!(
        mod_content,
        "    #[error(\"Transition '{{transition}}' not allowed from state '{{from}}'\")]"
    )
    .unwrap();
    writeln!(mod_content, "    TransitionNotAllowed {{").unwrap();
    writeln!(mod_content, "        transition: String,").unwrap();
    writeln!(mod_content, "        from: String,").unwrap();
    writeln!(mod_content, "    }},").unwrap();
    writeln!(mod_content).unwrap();
    writeln!(
        mod_content,
        "    #[error(\"Role '{{role}}' not authorized for transition '{{transition}}'\")]"
    )
    .unwrap();
    writeln!(mod_content, "    RoleNotAuthorized {{").unwrap();
    writeln!(mod_content, "        role: String,").unwrap();
    writeln!(mod_content, "        transition: String,").unwrap();
    writeln!(mod_content, "    }},").unwrap();
    writeln!(mod_content).unwrap();
    writeln!(
        mod_content,
        "    #[error(\"Guard condition failed for transition '{{0}}'\")]"
    )
    .unwrap();
    writeln!(mod_content, "    GuardFailed(String),").unwrap();
    writeln!(mod_content).unwrap();
    writeln!(
        mod_content,
        "    #[error(\"Cannot transition from final state '{{0}}'\")]"
    )
    .unwrap();
    writeln!(mod_content, "    FinalStateReached(String),").unwrap();
    writeln!(mod_content, "}}").unwrap();
    writeln!(mod_content).unwrap();

    // Re-exports (no longer need to include StateMachineError from individual files)
    for hook in hooks.iter() {
        let name = &hook.type_prefix();
        let snake = to_snake_case(&hook.name);
        let exports = format!("{}State, {}Transition, {}StateMachine", name, name, name);
        if group_by_domain {
            writeln!(mod_content, "pub use {}::{{{}}};", snake, exports).unwrap();
        } else {
            writeln!(
                mod_content,
                "pub use {}_state_machine::{{{}}};",
                snake, exports
            )
            .unwrap();
        }
    }

    mod_content
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::hook::{Hook, State, StateMachine, Transition};

    fn create_test_hook() -> Hook {
        let mut hook = Hook::new("User", "User");
        hook.state_machine = Some(StateMachine {
            field: "status".to_string(),
            states: vec![
                State {
                    name: "pending".to_string(),
                    initial: true,
                    ..Default::default()
                },
                State {
                    name: "active".to_string(),
                    ..Default::default()
                },
                State {
                    name: "inactive".to_string(),
                    ..Default::default()
                },
                State {
                    name: "suspended".to_string(),
                    final_state: true,
                    ..Default::default()
                },
            ],
            transitions: vec![
                Transition {
                    name: "activate".to_string(),
                    from: vec!["pending".to_string()],
                    to: "active".to_string(),
                    allowed_roles: vec!["admin".to_string()],
                    ..Default::default()
                },
                Transition {
                    name: "deactivate".to_string(),
                    from: vec!["active".to_string()],
                    to: "inactive".to_string(),
                    allowed_roles: vec!["admin".to_string()],
                    ..Default::default()
                },
                Transition {
                    name: "reactivate".to_string(),
                    from: vec!["inactive".to_string()],
                    to: "active".to_string(),
                    allowed_roles: vec!["admin".to_string()],
                    ..Default::default()
                },
                Transition {
                    name: "suspend".to_string(),
                    from: vec!["active".to_string(), "inactive".to_string()],
                    to: "suspended".to_string(),
                    allowed_roles: vec!["admin".to_string()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        hook
    }

    #[test]
    fn a_snake_case_hook_name_gives_upper_camel_case_types() {
        let generator = StateMachineGenerator::new();
        let mut hook = create_test_hook();
        hook.name = "digest_state".to_string();
        let sm = hook.state_machine.as_ref().unwrap();
        let all = [
            generator.generate_state_enum(&hook, sm).unwrap(),
            generator.generate_transition_enum(&hook, sm).unwrap(),
            generator.generate_state_machine_struct(&hook, sm).unwrap(),
        ]
        .concat();
        assert!(all.contains("pub enum DigestStateState"), "{all}");
        assert!(all.contains("pub enum DigestStateTransition"));
        assert!(all.contains("pub struct DigestStateStateMachine"));
        assert!(!all.contains("digest_stateState"), "no snake_case type names");
    }

    #[test]
    fn a_machine_whose_every_transition_is_a_wildcard_has_no_unreachable_arm() {
        let generator = StateMachineGenerator::new();
        let mut hook = create_test_hook();
        let sm = hook.state_machine.as_mut().unwrap();
        for t in &mut sm.transitions {
            t.from = vec!["*".to_string()];
        }
        let sm = hook.state_machine.as_ref().unwrap();
        let content = generator.generate_state_machine_struct(&hook, sm).unwrap();
        assert!(content.contains("(_, UserTransition::Activate) => true,"));
        assert!(!content.contains("_ => false,"), "every transition is matched by a wildcard arm");
    }

    /// `from: "*"` leaves every state, a final one included: a suspended user can be restored
    /// by a wildcard edge, so the final state is no dead end the guard refuses first.
    #[test]
    fn a_wildcard_edge_leaves_a_final_state_too() {
        let generator = StateMachineGenerator::new();
        let mut hook = create_test_hook();
        let sm = hook.state_machine.as_mut().unwrap();
        sm.transitions.push(Transition { name: "restore".into(), from: vec!["*".into()], to: "active".into(), ..Default::default() });
        let sm = hook.state_machine.as_ref().unwrap();
        assert!(sm.transitions_from("suspended").iter().any(|t| t.name == "restore"));
        let content = generator.generate_state_machine_struct(&hook, sm).unwrap();
        assert!(!content.contains("UserState::Suspended) {\n            return false;"), "{content}");
        assert!(content.contains("(_, UserTransition::Restore) => true,"), "{content}");
        // Without the wildcard edge the final state stays terminal.
        let plain = create_test_hook();
        let content = generator.generate_state_machine_struct(&plain, plain.state_machine.as_ref().unwrap()).unwrap();
        assert!(content.contains("if matches!(self.current_state, UserState::Suspended) {\n            return false;"), "{content}");
    }

    #[test]
    fn test_generate_state_enum() {
        let generator = StateMachineGenerator::new();
        let hook = create_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();

        let result = generator.generate_state_enum(&hook, sm);
        assert!(result.is_ok());

        let content = result.unwrap();
        assert!(content.contains("pub enum UserState"));
        assert!(content.contains("Pending"));
        assert!(content.contains("Active"));
        assert!(content.contains("Suspended"));
        assert!(content.contains("impl Default for UserState"));
    }

    #[test]
    fn test_generate_transition_enum() {
        let generator = StateMachineGenerator::new();
        let hook = create_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();

        let result = generator.generate_transition_enum(&hook, sm);
        assert!(result.is_ok());

        let content = result.unwrap();
        assert!(content.contains("pub enum UserTransition"));
        assert!(content.contains("Activate"));
        assert!(content.contains("Deactivate"));
        assert!(content.contains("allowed_roles"));
    }

    #[test]
    fn test_generate_state_machine_struct() {
        let generator = StateMachineGenerator::new();
        let hook = create_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();

        let result = generator.generate_state_machine_struct(&hook, sm);
        assert!(result.is_ok());

        let content = result.unwrap();
        assert!(content.contains("pub struct UserStateMachine"));
        assert!(content.contains("can_transition"));
        assert!(content.contains("transition_with_role"));
        assert!(content.contains("StateMachineError"));
        // Non-nullable machines keep the plain state type everywhere.
        assert!(!content.contains("from_opt_state"));
        assert!(!content.contains("Option<UserState>"));
    }

    /// A machine over a nullable field: the survey session shape — armed from
    /// NULL, started once, ended back to NULL.
    fn create_nullable_test_hook() -> Hook {
        let mut hook = Hook::new("SurveySession", "Survey");
        hook.state_machine = Some(StateMachine {
            field: "session_state".to_string(),
            states: vec![
                State {
                    name: "ready".to_string(),
                    initial: true,
                    ..Default::default()
                },
                State {
                    name: "in_progress".to_string(),
                    ..Default::default()
                },
            ],
            transitions: vec![
                Transition {
                    name: "arm".to_string(),
                    from: vec![crate::ast::NULL_STATE.to_string()],
                    to: "ready".to_string(),
                    ..Default::default()
                },
                Transition {
                    name: "start".to_string(),
                    from: vec!["ready".to_string()],
                    to: "in_progress".to_string(),
                    ..Default::default()
                },
                Transition {
                    name: "end".to_string(),
                    from: vec!["ready".to_string(), "in_progress".to_string()],
                    to: crate::ast::NULL_STATE.to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        hook
    }

    #[test]
    fn nullable_machine_detects_the_boundary() {
        let hook = create_nullable_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();
        assert!(sm.is_nullable());

        let plain = create_test_hook();
        assert!(!plain.state_machine.as_ref().unwrap().is_nullable());
    }

    #[test]
    fn nullable_machine_targets_are_optional() {
        let generator = StateMachineGenerator::new();
        let hook = create_nullable_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();

        let content = generator.generate_transition_enum(&hook, sm).unwrap();
        assert!(content.contains("pub fn target_state(&self) -> Option<SurveySessionState>"));
        assert!(content.contains("Self::Arm => Some(SurveySessionState::Ready),"));
        assert!(content.contains("Self::End => None,"));
    }

    #[test]
    fn nullable_machine_struct_rides_option() {
        let generator = StateMachineGenerator::new();
        let hook = create_nullable_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();

        let content = generator.generate_state_machine_struct(&hook, sm).unwrap();
        assert!(content.contains("current_state: Option<SurveySessionState>"));
        assert!(content.contains("current_state: None"));
        assert!(content.contains("pub fn from_opt_state(state: Option<SurveySessionState>)"));
        assert!(content.contains("(None, SurveySessionTransition::Arm) => true"));
        assert!(content.contains("(Some(SurveySessionState::Ready), SurveySessionTransition::Start) => true"));
        assert!(content.contains("pub fn transition_to_state(&mut self, target: Option<SurveySessionState>)"));
    }

    #[test]
    fn nullable_machine_generated_tests_compile_shapes() {
        let generator = StateMachineGenerator::new();
        let hook = create_nullable_test_hook();
        let sm = hook.state_machine.as_ref().unwrap();

        let mut content = String::new();
        generator.generate_tests(&mut content, &hook, sm).unwrap();
        assert!(content.contains("assert_eq!(sm.current_state(), None);"));
        assert!(!content.contains("|s| s.is_initial()"));
        assert!(content.contains("map_or(false, |s| s.is_final())"));
    }
}
