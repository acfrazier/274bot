use super::*;

/// Frozen `gen-namecollisions.ts` membership: a named, tradeable, unnoted
/// obj with a debugname. Pile models carry a generated name, not a content
/// one, and are left out.
fn collides(item: &GameItem) -> Option<(&str, &str)> {
    if item.is_certificate() || !item.tradeable || item.stack_variant {
        return None;
    }
    Some((item.alias.as_deref()?, item.name.as_deref()?))
}

pub(super) fn derive_aliases(items: &[GameItem]) -> Aliases {
    let mut groups: HashMap<String, Vec<Member>> = HashMap::new();
    for item in items {
        if let Some((debugname, name)) = collides(item) {
            groups
                .entry(name.to_lowercase())
                .or_default()
                .push((item.id, debugname, name));
        }
    }
    groups.into_values().flat_map(distinguish).collect()
}

/// Frozen `distinguish` + `usable` + `titled` over one same-name group: the
/// debugname tokens every member shares are dropped, and what is left (minus
/// digits and single letters) names the member.
fn distinguish(mut members: Vec<Member>) -> Vec<(i32, ItemAlias)> {
    if members.len() < 2 {
        return Vec::new();
    }
    members.sort_by_key(|(id, _, _)| *id);
    let tokens: Vec<Vec<&str>> = members
        .iter()
        .map(|(_, debugname, _)| tokens_of(debugname))
        .collect();
    let shared: Vec<&str> = tokens[0]
        .iter()
        .copied()
        .filter(|t| is_shared(t, &tokens))
        .collect();
    let group = members[0].2;
    members
        .iter()
        .zip(&tokens)
        .filter_map(|((id, _, _), tokens)| {
            let words = member_words(tokens, &shared);
            let label = titled(group, words.first()?);
            Some((*id, ItemAlias::new(words, label)))
        })
        .collect()
}

fn tokens_of(debugname: &str) -> Vec<&str> {
    debugname.split('_').filter(|t| !t.is_empty()).collect()
}

/// Whether every member's debugname carries `token`.
fn is_shared(token: &&str, tokens: &[Vec<&str>]) -> bool {
    tokens.iter().all(|other| other.contains(token))
}

fn member_words(tokens: &[&str], shared: &[&str]) -> Vec<String> {
    tokens
        .iter()
        .filter(|t| !shared.contains(t) && usable(t))
        .map(|t| t.to_string())
        .collect()
}

fn usable(word: &str) -> bool {
    word.chars().count() > 1 && !word.chars().any(|c| c.is_ascii_digit())
}

fn titled(name: &str, word: &str) -> String {
    let mut chars = word.chars();
    let head: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    format!("{head}{} {}", chars.as_str(), name.to_lowercase())
}
