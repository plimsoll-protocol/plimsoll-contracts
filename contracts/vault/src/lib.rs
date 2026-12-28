#![no_std]
use soroban_sdk::{contract, contractimpl, Address, Env, Symbol};

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    pub fn withdraw_partial(env: Env, reporter: Address, amount: i128) {
        reporter.require_auth();
        assert!(amount > 0, "withdrawal amount must be positive");
        let key = (Symbol::new(&env, "stake"), reporter);
        let current_stake: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        assert!(current_stake >= amount, "insufficient stake for partial withdrawal");
        env.storage().persistent().set(&key, &(current_stake - amount));
    }
}
