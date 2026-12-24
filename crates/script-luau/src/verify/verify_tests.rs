use super::*;

const VALID_NAV_WEDGE_SCRIPT: &str = r#"--!nonstrict
manifest {
    apiVersion = 2,
    name = "Nav Wedge Recovery Smoke",
    version = "0.1.0",
    author = "test",
    description = "Verify walk failure recovery through route.inspect and loc.interact.",
    category = "Utility",
    tags = { "nav", "recovery" },
    settings = {},
    capabilities = {},
}

return {
    tick = function(api)
        local walk = api.walk.to(3209, 3220, 0)
        if not walk.ok then
            local x, z, level = api.status.tile()
            if x then
                api.route.inspect(
                    { x = x, z = z, level = level },
                    { x = 3209, z = 3220, level = 0 }
                )
                api.wait()
                local res = api.route.result()
                if res and not res.ok then
                    api.loc.interact({ x = 3223, z = 3218, level = 0 }, "Open")
                    api.wait()
                end
            end
            api.walk.to(3209, 3220, 0)
        end
        api.stop("recovered")
    end,
}
"#;

const BROKEN_HALLUCINATED_API_SCRIPT: &str = r#"--!nonstrict
manifest {
    apiVersion = 2,
    name = "Broken Bank Script",
    version = "0.1.0",
    author = "test",
    description = "Intentionally calls a misspelled bank API.",
    category = "Utility",
    tags = { "bank" },
    settings = {},
    capabilities = {},
}

return {
    tick = function(api)
        api.bank.openNearst()
        api.stop("done")
    end,
}
"#;

const FIXED_BANK_SCRIPT: &str = r#"--!nonstrict
manifest {
    apiVersion = 2,
    name = "Fixed Bank Script",
    version = "0.1.0",
    author = "test",
    description = "Opens and closes the nearest bank cleanly.",
    category = "Utility",
    tags = { "bank" },
    settings = {},
    capabilities = {},
}

return {
    tick = function(api)
        api.bank.openNearest()
        api.bank.close()
        api.stop("done")
    end,
}
"#;

#[test]
fn api_trie_constrains_prefixes_and_leaves_strings_unconstrained() {
    let trie = ApiTrie::build_live_trie();
    assert!(trie.member_paths().len() >= 70);
    assert!(trie.has_api_member("bank.openNearest"));
    assert!(trie.has_api_member("route.inspect"));
    assert!(trie.has_api_member("route.result"));

    let after_bank_open = trie
        .allowed_next_bytes(b"local ok = api.bank.open")
        .expect("inside api.bank.open prefix");
    assert!(after_bank_open[usize::from(b'N')]);
    assert!(after_bank_open[usize::from(b'B')]);
    assert!(after_bank_open[usize::from(b'S')]);
    assert!(!after_bank_open[usize::from(b'Z')]);
    assert!(!after_bank_open[usize::from(b'(')]);

    let after_complete = trie
        .allowed_next_bytes(b"api.bank.openNearest")
        .expect("exact api member allows call terminator");
    assert!(after_complete[usize::from(b'(')]);
    assert!(after_complete[usize::from(b' ')]);
    assert!(!after_complete[usize::from(b'x')]);

    assert!(trie.allowed_next_bytes(b"local x = 1 + ").is_none());
    assert!(trie
        .allowed_next_bytes(b"api.log(\"api.bank.open")
        .is_none());
    assert!(trie.allowed_next_bytes(b"-- api.bank.open").is_none());
    assert!(trie.allowed_next_bytes(b"my_api.bank.open").is_none());
}

#[test]
fn verify_source_exercises_nav_wedge_recovery_mode() {
    let input = VerifyInput {
        id: "nav_wedge_smoke".to_owned(),
        code: VALID_NAV_WEDGE_SCRIPT.to_owned(),
        expected_apis: vec![
            "walk.to".to_owned(),
            "route.inspect".to_owned(),
            "route.result".to_owned(),
            "loc.interact".to_owned(),
        ],
        expected_native_kinds: vec!["Walk".to_owned()],
        world_mode: VerifyWorldMode::NavWedge,
        ..VerifyInput::default()
    };
    let receipt = verify_script(&input);
    assert!(receipt.tier4_pass, "receipt failed: {receipt:#?}");
    assert!(receipt.stopped_cleanly);
    assert_eq!(receipt.stop_reason.as_deref(), Some("recovered"));
    assert!(
        receipt.emitted_interacts.iter().any(|s| s == "Loc"),
        "expected Loc interact, got {:?}",
        receipt.emitted_interacts
    );
}

#[test]
fn repair_feedback_suggests_closest_live_api_member() {
    let trie = ApiTrie::build_live_trie();
    let receipt = verify_source("bad_bank", BROKEN_HALLUCINATED_API_SCRIPT);
    assert!(!receipt.tier4_pass);
    let feedback = receipt
        .build_repair_feedback(&trie)
        .expect("hallucinated api produces repair feedback");
    assert_eq!(feedback.tier, RepairTier::HallucinatedApi);
    assert!(feedback
        .api_suggestions
        .iter()
        .any(|(bad, good)| bad == "bank.openNearst" && good == "bank.openNearest"));
    let text = feedback.format_repair_prompt();
    assert!(text.contains("api.bank.openNearest"), "{text}");
}

struct MockRepairStrategist {
    saw_suggestion: bool,
}

impl StrategistBackend for MockRepairStrategist {
    fn generate_script(
        &mut self,
        request: &StrategistRequest,
        _api_trie: &ApiTrie,
    ) -> Result<String, StrategistError> {
        if request.attempt_index == 0 {
            return Ok(format!("```luau\n{BROKEN_HALLUCINATED_API_SCRIPT}```"));
        }
        if let Some(fb) = &request.repair_feedback {
            self.saw_suggestion = fb
                .api_suggestions
                .iter()
                .any(|(_, good)| good == "bank.openNearest");
        }
        Ok(FIXED_BANK_SCRIPT.to_owned())
    }
}

#[test]
fn verified_repair_loop_fixes_script_on_second_attempt() {
    let mut backend = MockRepairStrategist {
        saw_suggestion: false,
    };
    let config = RepairLoopConfig {
        id: "repair_smoke".to_owned(),
        max_attempts: 3,
        expected_apis: vec!["bank.openNearest".to_owned(), "bank.close".to_owned()],
        expected_native_kinds: vec!["BankPlan".to_owned()],
        world_mode: VerifyWorldMode::Nominal,
    };
    let outcome = run_verified_repair_loop(&mut backend, "Open nearest bank and close it", &config)
        .expect("mock strategist succeeds");
    assert!(outcome.passed, "outcome failed: {outcome:#?}");
    assert!(backend.saw_suggestion);
    assert_eq!(outcome.attempts.len(), 2);
    assert!(!outcome.attempts[0].receipt.tier4_pass);
    assert!(outcome.attempts[1].receipt.tier4_pass);
}
