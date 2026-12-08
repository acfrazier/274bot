use super::catalog_option_table;

#[test]
fn cook_location_options_bracket_the_named_bank_catalog() {
    match api::named_banks::bank_catalog() {
        Ok(banks) => {
            let options = catalog_option_table("COOK_LOCATION_OPTIONS")
                .expect("cook location options")
                .expect("COOK_LOCATION_OPTIONS table");
            assert_eq!(options.first().map(String::as_str), Some("Auto"));
            assert_eq!(options.last().map(String::as_str), Some("Custom"));
            let middle: Vec<&str> = options[1..options.len() - 1]
                .iter()
                .map(String::as_str)
                .collect();
            let expected: Vec<&str> = banks.iter().map(|bank| bank.name).collect();
            assert_eq!(middle, expected);
        }
        Err(error) => {
            assert_eq!(
                catalog_option_table("COOK_LOCATION_OPTIONS"),
                Err(error),
                "no-local-data build propagates the same FactError"
            );
        }
    }
}
