//! A sender's domain made to look like one the user knows: their own, or
//! one they have written to. `u-b-c.com` for `ubc.ca`, `paypa1.com` for
//! `paypal.com`, `micros0ft-support.com` is not caught: only a name made to
//! pass for one at a glance is.

/// The domain of `known` that `domain` imitates, if it does: not it, nor
/// one of its own (`stat.ubc.ca` is `ubc.ca`'s), but its name, the part
/// before what is registered under, read alike once hyphens, look-alike
/// letters and digits are put aside, or one letter changed or two swapped
/// where the name is long enough for that to be no accident. The same name under
/// another ending, `ubc.com` beside `ubc.ca`, is not said: an organisation
/// often has both.
pub fn imitated<'a>(domain: &str, known: &'a [String]) -> Option<&'a str> {
    let domain = domain.trim().trim_end_matches('.').to_lowercase();
    let name = name_of(&domain)?;
    // Of the user's own or theirs: never said.
    if known.iter().any(|k| same_or_within(&domain, k)) {
        return None;
    }
    known
        .iter()
        .filter(|k| !same_or_within(k, &domain))
        .find(|k| {
            let Some(theirs) = name_of(k) else {
                return false;
            };
            if theirs == name {
                return false;
            }
            skeleton(&theirs) == skeleton(&name)
                || (theirs.chars().count() >= 5 && one_apart(&theirs, &name))
        })
        .map(String::as_str)
}

/// Whether `a` is `b`, or a domain of it, as `stat.ubc.ca` of `ubc.ca`.
fn same_or_within(a: &str, b: &str) -> bool {
    let b = b.trim_end_matches('.').to_lowercase();
    a == b || a.ends_with(&format!(".{b}"))
}

/// The name a domain is registered as: the label before its ending, the
/// ending two labels where the first is a country's own (`co.uk`, `ac.jp`).
fn name_of(domain: &str) -> Option<String> {
    let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
    let n = labels.len();
    if n < 2 {
        return None;
    }
    const SECOND: &[&str] = &[
        "co", "ac", "com", "org", "net", "gov", "edu", "or", "ne", "go",
    ];
    let at = if n >= 3 && labels[n - 1].len() == 2 && SECOND.contains(&labels[n - 2]) {
        n - 3
    } else {
        n - 2
    };
    Some(labels[at].to_string())
}

/// A name as it reads at a glance: no hyphens, and each letter or digit
/// passed off as another put back.
fn skeleton(name: &str) -> String {
    let plain: String = name
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .map(|c| match c {
            '0' => 'o',
            '1' | 'i' => 'l',
            '3' => 'e',
            '5' => 's',
            '@' => 'a',
            _ => c,
        })
        .collect();
    plain.replace("rn", "m").replace("vv", "w")
}

/// Whether `a` and `b`, of one length, are one letter changed, or two side
/// by side swapped. A letter added is not: `toronto` is not `utoronto`
/// made over, but another's name.
fn one_apart(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len() != b.len() {
        return false;
    }
    let differ: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
    differ.len() == 1
        || (differ.len() == 2
            && differ[1] == differ[0] + 1
            && a[differ[0]] == b[differ[1]]
            && a[differ[1]] == b[differ[0]])
}

#[cfg(test)]
mod tests {
    use super::imitated;

    fn known() -> Vec<String> {
        [
            "ubc.ca",
            "stat.ubc.ca",
            "paypal.com",
            "gmail.com",
            "nature.com",
            "ox.ac.uk",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn a_domain_made_to_pass_for_one_known_is_said() {
        let k = known();
        assert_eq!(imitated("u-b-c.com", &k), Some("ubc.ca"));
        assert_eq!(imitated("paypa1.com", &k), Some("paypal.com"));
        assert_eq!(imitated("gmall.com", &k), Some("gmail.com"));
        assert_eq!(
            imitated("rnature.com", &k),
            None,
            "a letter added: another's name"
        );
        assert_eq!(imitated("natrue.com", &k), Some("nature.com"));
        assert_eq!(imitated("o-x.ac.uk", &k), Some("ox.ac.uk"));
    }

    #[test]
    fn the_known_their_own_and_others_are_not() {
        let k = known();
        for fine in [
            "ubc.ca",
            "stat.ubc.ca",
            "cs.ubc.ca",
            "UBC.CA",
            "ubc.com",
            "sfu.ca",
            "uvic.ca",
            "example.org",
            "gmail.com",
            "mail.paypal.com",
        ] {
            assert_eq!(imitated(fine, &k), None, "{fine}");
        }
        // Another's name, one letter more or less: the city, the university.
        let toronto = vec!["utoronto.ca".to_string(), "ualberta.ca".to_string()];
        for fine in ["toronto.ca", "alberta.ca"] {
            assert_eq!(imitated(fine, &toronto), None, "{fine}");
        }
    }
}
