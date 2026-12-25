//! The scripts that Lerevar knows: `suggested.json`, a list of recipes. It has addresses and
//! no scripts, since most authors have not said that others may pass theirs on.
//!
//! A script is in it only when players have played with it. These are not, since something that
//! players ordinarily do ends the game for everybody:
//! - `kanaFurniture`: putting down a piece of furniture. It was written for TES3MP 0.7.
//! - `decorateHelp`: its "Fine Tune Scale", when nothing has been put down before.
//! - `companionShare`: giving to or taking from a companion who stands across the border of an
//!   outdoor cell.

use std::sync::OnceLock;

use super::address::is_same_address;
use crate::server_scripts::Recipe;

pub(super) fn suggested() -> &'static [Recipe] {
    static LIST: OnceLock<Vec<Recipe>> = OnceLock::new();
    LIST.get_or_init(|| {
        let list = include_str!("../suggested.json");
        // A test sees to it that it can be read and that each recipe is good.
        serde_json::from_str(list).unwrap_or_default()
    })
}

/// The addresses that these scripts come from, each once.
pub fn suggested_sources() -> Vec<String> {
    let mut sources: Vec<String> = Vec::new();
    for recipe in suggested() {
        if !sources.contains(&recipe.source) {
            sources.push(recipe.source.clone());
        }
    }
    sources
}

pub(super) fn suggested_in(source: &str) -> impl Iterator<Item = &'static Recipe> + use<'_> {
    let list = suggested().iter();
    list.filter(move |recipe| is_same_address(&recipe.source, source))
}

pub(super) fn suggested_named(name: &str) -> Option<&'static Recipe> {
    suggested().iter().find(|recipe| recipe.name == name)
}

/// The scripts that come along with `recipe`, those that they need included, each before
/// those that need it.
pub(super) fn brings(recipe: &Recipe) -> Vec<&'static Recipe> {
    fn add(recipe: &Recipe, found: &mut Vec<&'static Recipe>, above: &mut Vec<String>) {
        for name in &recipe.needs {
            let Some(needed) = suggested_named(name).filter(|_| !above.contains(name)) else {
                continue;
            };
            above.push(name.clone());
            add(needed, found, above);
            found.push(needed);
        }
    }
    let mut found = Vec::new();
    add(recipe, &mut found, &mut vec![recipe.name.clone()]);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_scripts::sources::normalize_address;
    use std::collections::HashSet;

    #[test]
    fn every_suggested_recipe_is_good_and_has_what_it_needs() {
        let list: Vec<Recipe> = serde_json::from_str(include_str!("../suggested.json")).unwrap();
        assert!(!list.is_empty());
        let names: HashSet<_> = list.iter().map(|recipe| &recipe.name).collect();
        assert_eq!(names.len(), list.len(), "two of one name");
        let places: HashSet<_> = list
            .iter()
            .map(|recipe| recipe.place.to_lowercase())
            .collect();
        assert_eq!(places.len(), list.len(), "two in one place");
        for recipe in &list {
            assert_eq!(recipe.check(), Ok(()));
            let address = normalize_address(&recipe.source);
            assert_eq!(address.as_ref(), Ok(&recipe.source));
            assert!(
                recipe.tried.is_some() && !recipe.about.is_empty(),
                "{}",
                recipe.name
            );
            for need in &recipe.needs {
                assert!(names.contains(need), "{} needs {need}", recipe.name);
            }
        }
        assert_eq!(suggested(), list);
    }

    #[test]
    fn what_comes_along_is_named_with_what_that_needs() {
        let mut letters = suggested_named("noteWriting").unwrap().clone();
        letters.name = "letters".to_owned();
        letters.needs = vec!["noteWriting".to_owned()];
        let along = brings(&letters);
        let along: Vec<_> = along.iter().map(|recipe| recipe.name.as_str()).collect();
        assert_eq!(along, ["playerPacketHelper", "noteWriting"]);
    }

    /// Why each of them is not in the list is said at the top.
    #[test]
    fn scripts_that_end_the_game_are_not_suggested() {
        for name in ["kanaFurniture", "decorateHelp", "companionShare"] {
            assert_eq!(suggested_named(name), None);
        }
    }
}
