use super::*;

impl FixtureDefinitions {
    pub(in crate::scenario_luau) fn prepare_seed(
        &self,
        operation: BuiltinSeed,
        args: &Map<String, Value>,
    ) -> Result<PreparedSeed, String> {
        match operation {
            BuiltinSeed::Teleport => {
                require_keys(args, &["x", "z", "level"], &[])?;
                Ok(PreparedSeed::Teleport {
                    x: integer_arg(args, "x", 0, 16_383)?,
                    z: integer_arg(args, "z", 0, 16_383)?,
                    level: integer_arg(args, "level", 0, 3)?,
                })
            }
            BuiltinSeed::Give | BuiltinSeed::GiveBank => self.prepare_give(operation, args),
            BuiltinSeed::ClearInventory => {
                require_keys(args, &[], &[])?;
                Ok(PreparedSeed::ClearInventory)
            }
            BuiltinSeed::ClearBank => {
                require_keys(args, &[], &[])?;
                Ok(PreparedSeed::ClearBank)
            }
            BuiltinSeed::SetStat | BuiltinSeed::ResetAndAdvanceStat => {
                self.prepare_stat(operation, args)
            }
            BuiltinSeed::SetVar => self.prepare_set_var(args),
            BuiltinSeed::EnergyFullRunOn => {
                require_keys(args, &[], &[])?;
                Ok(PreparedSeed::EnergyFullRunOn {
                    run_varp_id: self.option_run_id,
                    run_on_value: self.option_run_on,
                })
            }
        }
    }

    fn prepare_give(
        &self,
        operation: BuiltinSeed,
        args: &Map<String, Value>,
    ) -> Result<PreparedSeed, String> {
        require_keys(args, &["item", "count"], &[])?;
        let alias = string_arg(args, "item")?.to_owned();
        validate_name(&alias, "item")?;
        let item_id = *self
            .objects
            .get(&alias)
            .ok_or_else(|| "item alias is not present in selected obj.pack".to_string())?;
        let count = integer_arg(args, "count", 1, i32::MAX as i64)?;
        if operation == BuiltinSeed::Give {
            Ok(PreparedSeed::Give {
                alias,
                item_id,
                count,
            })
        } else {
            Ok(PreparedSeed::GiveBank {
                alias,
                item_id,
                count,
            })
        }
    }

    fn prepare_stat(
        &self,
        operation: BuiltinSeed,
        args: &Map<String, Value>,
    ) -> Result<PreparedSeed, String> {
        require_keys(args, &["skill", "level"], &[])?;
        let skill = string_arg(args, "skill")?.to_owned();
        validate_name(&skill, "skill")?;
        let skill_def = self
            .skills
            .get(&skill)
            .ok_or_else(|| "skill is not enabled by selected engine content".to_string())?;
        let (min, max) = if operation == BuiltinSeed::SetStat {
            (1, 99)
        } else {
            (2, 99)
        };
        let level = integer_arg(args, "level", min, max)?;
        let xp_tenths = engine_xp_tenths(&self.xp_tenths_by_index, level)?;
        if operation == BuiltinSeed::SetStat {
            Ok(PreparedSeed::SetStat {
                skill,
                skill_id: skill_def.id,
                level,
                xp_tenths,
            })
        } else {
            Ok(PreparedSeed::ResetAndAdvanceStat {
                skill,
                skill_id: skill_def.id,
                level,
                xp_tenths,
            })
        }
    }

    fn prepare_set_var(&self, args: &Map<String, Value>) -> Result<PreparedSeed, String> {
        require_keys(args, &["name", "value"], &["confirmation"])?;
        let name = string_arg(args, "name")?;
        validate_name(name, "variable")?;
        let variable = self
            .variables
            .get(name)
            .ok_or_else(|| "variable is not present in selected profile definitions".to_string())?;
        if !matches!(variable.scope, 0 | 1) {
            return Err("variable has an unsupported varp scope".into());
        }
        if variable.kind != VariableKind::Integer {
            return Err("set_var only accepts numeric INT varps or varbits".into());
        }
        let (min, max) = variable.numeric_range();
        let value = integer_arg(args, "value", min, max)?;
        let confirmation = match args.get("confirmation") {
            None => SetVarConfirmation::State,
            Some(Value::String(value)) if value == "state" => SetVarConfirmation::State,
            Some(Value::String(value)) if value == "operation" => SetVarConfirmation::Operation,
            _ => return Err("set_var confirmation must be state or operation".into()),
        };
        if confirmation == SetVarConfirmation::Operation && !variable.transmit {
            return Err("set_var operation confirmation requires a transmitting base varp".into());
        }
        Ok(PreparedSeed::SetVar {
            variable: variable.clone(),
            value,
            confirmation,
        })
    }

    pub(in crate::scenario_luau) fn prepare_getvar(
        &self,
        args: &Map<String, Value>,
    ) -> Result<(VariableDefinition, ExpectedValue), String> {
        require_keys(args, &["name", "value"], &[])?;
        let name = string_arg(args, "name")?;
        validate_name(name, "variable")?;
        let definition = self
            .variables
            .get(name)
            .ok_or_else(|| "variable is not present in selected profile definitions".to_string())?;
        if !matches!(definition.scope, 0 | 1) {
            return Err("variable has an unsupported varp scope".into());
        }
        let expected = getvar_expected_value(definition, args)?;
        Ok((definition.clone(), expected))
    }
}

/// The value a `server_var` predicate must read back, typed by the variable's kind.
fn getvar_expected_value(
    definition: &VariableDefinition,
    args: &Map<String, Value>,
) -> Result<ExpectedValue, String> {
    match definition.kind {
        VariableKind::Integer => {
            let (min, max) = definition.numeric_range();
            Ok(ExpectedValue::Integer(integer_arg(
                args, "value", min, max,
            )?))
        }
        VariableKind::String => match args.get("value") {
            Some(Value::String(value)) => Ok(ExpectedValue::String(value.clone())),
            _ => Err("string varp checks require a string value".into()),
        },
        VariableKind::Unsupported(type_code) => Err(format!(
            "server_var does not support variable type {type_code}"
        )),
    }
}
