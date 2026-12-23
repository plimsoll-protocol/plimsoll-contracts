#![no_std]
use soroban_sdk::{contract, contractimpl, Address, Env, Symbol};
use plimsoll_types::ReporterMetadata;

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
}
