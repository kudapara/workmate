//! The pets: Shona totems (mitupo). Their pixel art lives in `sprite`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Totem {
    /// Stable id stored in settings.
    pub id: &'static str,
    /// The totem's Shona name, used as the pet's name.
    pub name: &'static str,
    pub animal: &'static str,
    /// A line of the totem's praise poetry (chidawo), shown as the pet's greeting.
    pub praise: &'static str,
}

pub const TOTEMS: &[Totem] = &[
    Totem { id: "mhofu", name: "Mhofu", animal: "eland", praise: "Maita Mhofu, Mhukahuru." },
    Totem { id: "shumba", name: "Shumba", animal: "lion", praise: "Maita Shumba, Mhazi." },
    Totem { id: "nzou", name: "Nzou", animal: "elephant", praise: "Maita Nzou, Samanyanga." },
    Totem { id: "soko", name: "Soko", animal: "monkey", praise: "Maita Soko, Mukanya." },
    Totem { id: "mbizi", name: "Mbizi", animal: "zebra", praise: "Maita Mbizi, Tembo." },
    Totem { id: "hungwe", name: "Hungwe", animal: "fish eagle", praise: "Maita Hungwe, Shiri." },
    Totem { id: "nyati", name: "Nyati", animal: "buffalo", praise: "Maita Nyati." },
    Totem { id: "ngwena", name: "Ngwena", animal: "crocodile", praise: "Maita Ngwena." },
];

/// The totem with this id, or the eland when the id is unknown.
pub fn totem(id: &str) -> Totem {
    TOTEMS.iter().copied().find(|t| t.id == id).unwrap_or(TOTEMS[0])
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_ids_fall_back_to_the_eland() {
        assert_eq!(totem("dragon").id, "mhofu");
        assert_eq!(totem("nzou").animal, "elephant");
        let ids: std::collections::HashSet<_> = TOTEMS.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), TOTEMS.len(), "ids are unique");
    }
}
