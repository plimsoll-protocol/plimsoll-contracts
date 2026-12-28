#![no_std]
use soroban_sdk::{contract, contractimpl, Address, Env, Symbol};
use plimsoll_types::ReporterMetadata;

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterEndorsed {
    #[topic]
    pub applicant: Address,
    #[topic]
    pub endorser: Address,
    pub endorsement_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InactivityPolicySet {
    pub threshold_secs: u64,
    pub warning_secs: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndorsementWithdrawn {
    #[topic]
    pub applicant: Address,
    #[topic]
    pub endorser: Address,
    pub endorsement_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterInactivityWarning {
    #[topic]
    pub reporter: Address,
    pub last_active_at: u64,
    pub suspend_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterInactivitySuspended {
    #[topic]
    pub reporter: Address,
    pub last_active_at: u64,
    pub suspended_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndorsementThresholdSet {
    #[topic]
    pub threshold: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReporterActivityRecorded {
    #[topic]
    pub reporter: Address,
    pub last_active_at: u64,
}

#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum InactivityStatus {
    Active = 0,
    Warning = 1,
    Suspended = 2,
}

#[contract]
pub struct ReporterRegistry;

#[contractimpl]
impl ReporterRegistry {
    pub fn set_metadata(env: Env, reporter: Address, metadata: ReporterMetadata) {
        reporter.require_auth();
        if let Some(domain) = &metadata.stellar_toml_domain {
            assert!(!domain.is_empty(), "stellar.toml domain cannot be empty");
        }
        env.storage().persistent().set(&Symbol::new(&env, "meta"), &metadata);
    }

    pub fn get_metadata(env: Env, reporter: Address) -> Option<ReporterMetadata> {
        env.storage().persistent().get(&Symbol::new(&env, "meta"))
    }

    /// The ledger at which the reporter's last report was accepted, if the
    /// registry has seen one.
    pub fn last_report_ledger(env: Env, reporter: Address) -> Option<u32> {
        read_last_report_ledger(&env, &reporter)
    }

    /// Set how many ledgers of inactivity cost a reporter one point of
    /// reputation. Zero disables decay. Stored scores are untouched: the
    /// window only changes what `get_reporter_score` computes.
    pub fn set_score_decay_ledgers(env: Env, decay_ledgers: u32) {
        admin(&env).require_auth();
        env.storage()
            .instance()
            .set(&DataKey::ScoreDecayLedgers, &decay_ledgers);
        bump_instance(&env);
        ScoreDecayUpdated { decay_ledgers }.publish(&env);
    }

    /// The configured decay window in ledgers. Zero means decay is off.
    pub fn score_decay_ledgers(env: Env) -> u32 {
        configured_score_decay(&env)
    }
}
