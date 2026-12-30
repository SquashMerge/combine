//! Which of the engine's features have to be off for a page, and whether they are. The engine is
//! asked for its features one after the other, by name.

/// What a page needs off.
pub struct Switches<'a> {
    /// Have to be there, and off.
    needed: &'a [&'a str],
    /// Have to be off where the engine has them.
    if_there: &'a [&'a str],
    missing: Vec<&'a str>,
    stays: Option<String>,
}

impl<'a> Switches<'a> {
    pub fn new(needed: &'a [&'a str], if_there: &'a [&'a str]) -> Switches<'a> {
        Switches {
            needed,
            if_there,
            missing: needed.to_vec(),
            stays: None,
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.needed.contains(&name) || self.if_there.contains(&name)
    }

    /// The engine has this one, and says whether it is still on after it was switched off. None when
    /// it can't be switched or doesn't say: then it counts as on.
    pub fn seen(&mut self, name: &str, is_on: Option<bool>) {
        if !self.has(name) {
            return;
        }
        self.missing.retain(|other| *other != name);
        if is_on.unwrap_or(true) {
            self.stays.get_or_insert_with(|| name.to_owned());
        }
    }

    /// Fails with the name of one that couldn't be switched off.
    pub fn end(self) -> Result<(), String> {
        match self.stays.as_deref().or(self.missing.first().copied()) {
            Some(name) => Err(name.to_owned()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Option<bool> = Some(true);
    const OFF: Option<bool> = Some(false);

    fn ends(
        needed: &[&str],
        if_there: &[&str],
        seen: &[(&str, Option<bool>)],
    ) -> Result<(), String> {
        let mut switches = Switches::new(needed, if_there);
        for (name, is_on) in seen {
            switches.seen(name, *is_on);
        }
        switches.end()
    }

    #[test]
    fn one_that_is_there_has_to_be_off() {
        let off = [("a", OFF), ("b", OFF), ("other", ON)];
        assert_eq!(ends(&["a"], &["b"], &off), Ok(()));
        let on = |name: &str| Err(name.to_owned());
        assert_eq!(ends(&["a"], &["b"], &[("a", ON), ("b", OFF)]), on("a"));
        assert_eq!(ends(&["a"], &["b"], &[("a", OFF), ("b", ON)]), on("b"));
        // It is there, but can't be switched.
        assert_eq!(ends(&["a"], &["b"], &[("a", OFF), ("b", None)]), on("b"));
        assert_eq!(ends(&["a"], &["b"], &[("a", None), ("b", OFF)]), on("a"));
    }

    #[test]
    fn only_a_needed_one_has_to_be_there() {
        assert_eq!(ends(&["a"], &["b"], &[("a", OFF)]), Ok(()));
        assert_eq!(ends(&[], &["b"], &[]), Ok(()));
        assert_eq!(ends(&["a"], &["b"], &[("b", OFF)]), Err("a".to_owned()));
    }
}
