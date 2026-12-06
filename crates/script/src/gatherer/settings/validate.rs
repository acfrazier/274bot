//! Decoding and validating the Gatherer settings bag. Each check names the
//! setting it guards, and the first failing check is the one reported.

use super::{GathererSettings, Location, Skill, TargetPreference};
use crate::native::{ConfigError, SettingsBag};
use serde::Deserialize;

impl GathererSettings {
    pub fn from_bag(bag: &SettingsBag) -> Result<Self, ConfigError> {
        Self::decode_bag(bag)?.validate()
    }

    pub(in crate::gatherer) fn from_bag_for_prepare(
        bag: &SettingsBag,
    ) -> Result<Self, ConfigError> {
        // A field-local location edit must save before the newly visible Site
        // picker can supply its value. Prepared.site_error remains the Start gate.
        Self::decode_bag(bag)?.validate_fields(true)
    }

    fn decode_bag(bag: &SettingsBag) -> Result<Self, ConfigError> {
        Self::deserialize(serde::de::value::MapDeserializer::new(
            bag.iter()
                // Old saved card parameters are no longer controls.
                .filter(|(key, _)| !matches!(key.as_str(), "useMageBank" | "useZanarisBank"))
                .map(|(key, value)| (key.as_str(), value)),
        ))
        .map_err(|error| ConfigError::new("", "invalid-settings", error.to_string()))
    }

    pub fn validate(self) -> Result<Self, ConfigError> {
        self.validate_fields(false)
    }

    fn validate_fields(mut self, allow_empty_site: bool) -> Result<Self, ConfigError> {
        let skill = self.validate_mode_fields(allow_empty_site)?;
        self.validate_bank_fields()?;
        self.validate_supply_fields()?;
        self.validate_policy_fields(skill)?;
        Ok(self)
    }

    /// Skill, radius, target preference, tick method, location and custom tile.
    fn validate_mode_fields(&mut self, allow_empty_site: bool) -> Result<Skill, ConfigError> {
        let skill = Skill::parse(&self.skill).ok_or_else(|| {
            ConfigError::new(
                "skill",
                "unsupported-skill",
                "supports Woodcutting, Mining and Fishing",
            )
        })?;
        ensure(
            (2..=64).contains(&self.radius),
            "radius",
            "invalid-radius",
            "radius must be between 2 and 64",
        )?;
        ensure(
            TargetPreference::parse(&self.target_preference).is_some(),
            "targetPreference",
            "invalid-option",
            "targetPreference must be Best tier or Nearest",
        )?;
        self.tick_method = canonical(&self.tick_method, &[("off", "Off"), ("knife", "Knife")])
            .ok_or_else(|| {
                ConfigError::new(
                    "tickMethod",
                    "invalid-option",
                    "tickMethod must be Off or Knife",
                )
            })?
            .into();
        ensure(
            Location::parse(&self.location).is_some(),
            "location",
            "invalid-option",
            "offers Start, Site, Auto and Custom locations",
        )?;
        let site_missing = !allow_empty_site
            && self.location.eq_ignore_ascii_case("site")
            && self.site.trim().is_empty();
        ensure(
            !site_missing,
            "site",
            "required",
            "Site location needs a named site",
        )?;
        let custom_missing =
            self.location.eq_ignore_ascii_case("custom") && self.custom_tile.is_none();
        ensure(
            !custom_missing,
            "customTile",
            "required",
            "Custom location needs a tile",
        )?;
        Ok(skill)
    }

    /// Disposition and bank: the bank is `Nearest` or a named catalog bank.
    fn validate_bank_fields(&mut self) -> Result<(), ConfigError> {
        self.disposition = canonical(&self.disposition, &[("power", "Power"), ("bank", "Bank")])
            .ok_or_else(|| {
                ConfigError::new(
                    "disposition",
                    "invalid-option",
                    "disposition must be Power or Bank",
                )
            })?
            .into();
        self.bank = if self.bank.eq_ignore_ascii_case("nearest") {
            "Nearest".into()
        } else {
            named_bank(self.bank.trim())?
        };
        Ok(())
    }

    /// Bait, food, eat threshold, coins and reserve casts, and their dependencies.
    fn validate_supply_fields(&self) -> Result<(), ConfigError> {
        ensure(
            (1..=10_000).contains(&self.bait_target),
            "baitTarget",
            "invalid-range",
            "baitTarget must be between 1 and 10000",
        )?;
        ensure(
            (0..=28).contains(&self.food_target),
            "foodTarget",
            "invalid-range",
            "foodTarget must be between 0 and 28",
        )?;
        ensure(
            (0..=99).contains(&self.eat_below),
            "eatBelow",
            "invalid-range",
            "eatBelow must be between 0 and 99",
        )?;
        ensure(
            (0..=2_000_000_000).contains(&self.coin_target),
            "coinTarget",
            "invalid-range",
            "coinTarget must be between 0 and 2000000000",
        )?;
        ensure(
            (0..=1_000).contains(&self.reserve_casts),
            "reserveCasts",
            "invalid-range",
            "reserveCasts must be between 0 and 1000",
        )?;
        ensure(
            !(self.food_target > 0 && self.food.trim().is_empty()),
            "food",
            "required",
            "foodTarget requires a food item name",
        )?;
        ensure(
            !(self.reserve_casts > 0 && self.reserve_teleport.eq_ignore_ascii_case("off")),
            "reserveTeleport",
            "required",
            "reserveCasts requires a selected teleport spell",
        )?;
        let reserve_enabled = !self.reserve_teleport.trim().is_empty()
            && !self.reserve_teleport.eq_ignore_ascii_case("off");
        ensure(
            !(self.reserve_casts == 0 && reserve_enabled),
            "reserveCasts",
            "required",
            "an enabled reserve teleport requires at least one cast",
        )
    }

    /// Death policy and the resources of the selected skill.
    fn validate_policy_fields(&mut self, skill: Skill) -> Result<(), ConfigError> {
        self.death_policy = canonical(
            &self.death_policy,
            &[("recover", "Recover"), ("stop", "Stop")],
        )
        .ok_or_else(|| {
            ConfigError::new(
                "deathPolicy",
                "invalid-option",
                "deathPolicy must be Recover or Stop",
            )
        })?
        .into();
        let resources = self.resources_for(skill);
        let blank =
            resources.is_empty() || resources.iter().any(|resource| resource.trim().is_empty());
        ensure(
            !blank,
            match skill {
                Skill::Woodcutting => "woodcuttingResources",
                Skill::Mining => "miningResources",
                Skill::Fishing => "fishingMethod",
            },
            "required",
            "select at least one resource",
        )
    }
}

/// The canonical spelling of `value` when it matches one of `options` ignoring case.
fn canonical(value: &str, options: &[(&str, &'static str)]) -> Option<&'static str> {
    options
        .iter()
        .find(|(word, _)| value.eq_ignore_ascii_case(word))
        .map(|(_, canonical)| *canonical)
}

/// The catalog bank that `requested` names, ignoring case.
fn named_bank(requested: &str) -> Result<String, ConfigError> {
    let catalog = api::named_banks::bank_catalog()
        .map_err(|error| ConfigError::new("bank", "catalog-unavailable", format!("{error:?}")))?;
    catalog
        .iter()
        .find(|bank| bank.name.eq_ignore_ascii_case(requested))
        .map(|bank| bank.name.to_string())
        .ok_or_else(|| {
            ConfigError::new(
                "bank",
                "invalid-option",
                "bank must be Nearest or a named bank from the catalog",
            )
        })
}

fn ensure(ok: bool, field: &str, code: &str, message: &str) -> Result<(), ConfigError> {
    if ok {
        Ok(())
    } else {
        Err(ConfigError::new(field, code, message))
    }
}
