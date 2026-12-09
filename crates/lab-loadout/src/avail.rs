//! Availability: what an account can equip, and at what cost (`docs/plan.md`).
//!
//! An account (a farmer) owns items in quantities. Its **stock** of an item is the copies in
//! the farmer's inventory plus the copies equipped on its leeks: equipping moves a copy from
//! the inventory to the leek (client `leek.vue`: `remove-weapon` from the farmer on
//! `leek/add-weapon`), so two leeks wearing the same item need two copies. A copy the account
//! lacks is acquired, from one shared **budget** per account (habs, crystals, resources):
//!
//! - **crafted**: the account owns the crafting scheme (an item of kind scheme whose
//!   `params` is the scheme id; schemes are not consumed) and the ingredients, each of them
//!   owned, crafted or bought in turn (recursively);
//! - **bought**: the item is sold for habs (`buyable` with a `price`) or crystals
//!   (`buyable_crystals`).
//!
//! The cheaper of the two is taken (crystals valued at [`Prices::habs_per_crystal`]); a
//! craft that consumes only owned resources costs nothing. **Singleton** items (forgotten
//! weapons, some schemes) exist at most once per farmer: an account can never hold two, so
//! at most one of its leeks wears one. A **restat** (taking capital back) uses a restat potion:
//! an owned admin restat potion (item 58) first, else item 49, owned, crafted (scheme 36) or
//! bought.
//!
//! [`check_account`] checks a whole account at once: the loadouts proposed for every leek
//! (validated one by one), the copies they need against the stock, what must be acquired, the
//! potions, and the total cost against the budget.

use std::collections::BTreeMap;
use std::path::Path;

use leekwars_data::ItemKind;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::items::{Items, Kind};
use crate::loadout::Loadout;
use crate::validate::{Policy, validate};

/// Item id of the restat potion (`potion_restat`).
pub const RESTAT_POTION: i32 = 49;

/// Item id of the admin restat potion (`potion_restat_admin`: same effect, not sold, given by
/// the game; used first when owned).
pub const RESTAT_ADMIN_POTION: i32 = 58;

/// How deep crafting recurses into ingredients that must be crafted too.
const MAX_DEPTH: u32 = 4;

/// A farmer's inventory: habs, crystals and the free copies of each item (equipped copies
/// are not in it), item id → quantity.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    /// Habs.
    pub habs: u64,
    /// Crystals.
    pub crystals: u64,
    /// Free copies by item id (weapons, chips, components, resources, schemes, potions…).
    #[serde(default)]
    pub items: BTreeMap<i32, u32>,
}

impl Inventory {
    /// Reads an inventory JSON file (`{"habs", "crystals", "items": {"<id>": quantity}}`).
    pub fn read(path: &Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Loadout(format!("{}: {e}", path.display())))?;
        serde_json::from_str(&text).map_err(|e| Error::Loadout(format!("{}: {e}", path.display())))
    }

    /// Free copies of an item.
    pub fn count(&self, item: i32) -> u32 {
        self.items.get(&item).copied().unwrap_or(0)
    }

    /// The account's stock: these free copies plus every copy equipped on `worn` (one per
    /// weapon, chip and component of each loadout).
    pub fn stock(&self, worn: &[&Loadout]) -> Inventory {
        let mut stock = self.clone();
        for l in worn {
            for id in equipment(l) {
                *stock.items.entry(id).or_insert(0) += 1;
            }
        }
        stock
    }
}

/// Every item a loadout wears (weapons, chips, components), with repetitions.
pub fn equipment(l: &Loadout) -> impl Iterator<Item = i32> + '_ {
    l.weapons
        .iter()
        .chain(&l.chips)
        .copied()
        .chain(l.components.iter().map(|c| c.item))
}

/// An item as the market sells it (`market/get-item-templates`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    /// Price in habs, if sold for habs.
    pub habs: Option<u64>,
    /// Price in crystals, if sold for crystals.
    pub crystals: Option<u64>,
}

/// What the market sells and how purchases are valued.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prices {
    /// Habs one crystal is worth when choosing between paying in habs and in crystals
    /// (default 50 000: the restat potion's 500 000 habs or 10 crystals).
    pub habs_per_crystal: u64,
    /// Whether crafting is allowed.
    pub craft: bool,
    /// Whether buying is allowed.
    pub buy: bool,
    /// The market's listing, item id → prices. Without it, an item is sold when the game
    /// data marks it `market` and `buyable` (resources and components are not sold: they
    /// are only crafted or looted).
    pub listing: Option<BTreeMap<i32, Listing>>,
}

impl Default for Prices {
    fn default() -> Self {
        Prices {
            habs_per_crystal: 50_000,
            craft: true,
            buy: true,
            listing: None,
        }
    }
}

impl Prices {
    /// Reads the market listing from a `market/get-item-templates` response.
    pub fn read_listing(path: &Path) -> Result<BTreeMap<i32, Listing>, Error> {
        let err = |e: &dyn std::fmt::Display| Error::Loadout(format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(path).map_err(|e| err(&e))?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| err(&e))?;
        let entries: Vec<&serde_json::Value> = match &v["items"] {
            serde_json::Value::Object(m) => m.values().collect(),
            serde_json::Value::Array(a) => a.iter().collect(),
            _ => return Err(err(&"no `items`")),
        };
        let mut out = BTreeMap::new();
        for e in entries {
            let Some(id) = e["id"].as_i64().and_then(|i| i32::try_from(i).ok()) else {
                continue;
            };
            let habs = (e["buyable"].as_bool() == Some(true))
                .then(|| e["price"].as_u64())
                .flatten()
                .filter(|&p| p > 0);
            let crystals = (e["buyable_crystals"].as_bool() == Some(true))
                .then(|| e["crystals"].as_u64())
                .flatten()
                .filter(|&p| p > 0);
            out.insert(id, Listing { habs, crystals });
        }
        Ok(out)
    }

    /// What one copy of `item` costs on the market (`None`: not sold).
    pub fn listing(&self, items: &Items, item: i32) -> Option<Listing> {
        match &self.listing {
            Some(l) => l.get(&item).copied(),
            None => {
                let info = items.item(item)?;
                if !info.market {
                    return None;
                }
                Some(Listing {
                    habs: info.buyable.then_some(info.price).flatten().map(u64::from),
                    crystals: (info.buyable_crystals && info.crystals > 0)
                        .then_some(u64::from(info.crystals)),
                })
            }
        }
    }
}

/// How a copy was obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Source {
    /// A copy the account already had.
    Owned,
    /// Crafted with scheme `scheme` (ingredients listed as their own steps before it).
    Crafted {
        /// Scheme id.
        scheme: i32,
    },
    /// Bought for habs.
    Habs {
        /// Price.
        price: u64,
    },
    /// Bought for crystals.
    Crystals {
        /// Price.
        price: u64,
    },
}

/// One acquisition: an item obtained, how, and for what (`None`: wanted directly).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Item id.
    pub item: i32,
    /// Item name.
    pub name: String,
    /// Copies.
    pub quantity: u32,
    /// How.
    #[serde(flatten)]
    pub source: Source,
    /// The item it is an ingredient of, if any.
    pub ingredient_of: Option<i32>,
}

/// What remains of an account's means while acquiring items, and what was done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    /// Habs left.
    pub habs: u64,
    /// Crystals left.
    pub crystals: u64,
    /// Copies left (free and not yet promised), by item id.
    pub items: BTreeMap<i32, u32>,
    /// Acquisitions so far (ingredients before what they make).
    pub steps: Vec<Step>,
}

impl Budget {
    /// A budget from an account's stock.
    pub fn new(stock: &Inventory) -> Self {
        Budget {
            habs: stock.habs,
            crystals: stock.crystals,
            items: stock.items.clone(),
            steps: Vec::new(),
        }
    }

    /// Habs spent since `start`.
    pub fn habs_spent(&self, start: &Inventory) -> u64 {
        start.habs.saturating_sub(self.habs)
    }

    /// Crystals spent since `start`.
    pub fn crystals_spent(&self, start: &Inventory) -> u64 {
        start.crystals.saturating_sub(self.crystals)
    }

    fn take(&mut self, item: i32) -> bool {
        match self.items.get_mut(&item) {
            Some(q) if *q > 0 => {
                *q -= 1;
                true
            }
            _ => false,
        }
    }

    fn owns(&self, item: i32) -> bool {
        self.items.get(&item).is_some_and(|&q| q > 0)
    }

    fn cost(&self, before: &Budget, prices: &Prices) -> u64 {
        (before.habs - self.habs) + (before.crystals - self.crystals) * prices.habs_per_crystal
    }

    /// Promises one copy of `item`: a free copy if there is one, else the cheaper of crafting
    /// and buying. On failure the budget is unchanged and the reason returned.
    pub fn acquire(&mut self, items: &Items, item: i32, prices: &Prices) -> Result<Source, String> {
        self.acquire_at(items, item, prices, 0, None)
    }

    fn acquire_at(
        &mut self,
        items: &Items,
        item: i32,
        prices: &Prices,
        depth: u32,
        parent: Option<i32>,
    ) -> Result<Source, String> {
        if self.take(item) {
            return Ok(Source::Owned);
        }
        let name = items
            .item(item)
            .map_or_else(|| format!("#{item}"), |i| i.name.clone());
        if depth > MAX_DEPTH {
            return Err(format!("{name}: crafting too deep"));
        }
        let mut options: Vec<(u64, Budget, Source)> = Vec::new();
        let mut reasons = Vec::new();
        if prices.craft {
            for (scheme, scheme_item, ingredients, quantity) in schemes_of(items, item) {
                if !self.owns(scheme_item) {
                    reasons.push(format!("scheme {scheme} not owned"));
                    continue;
                }
                let mut trial = self.clone();
                let made = ingredients.iter().try_for_each(|&(ing, q)| {
                    (0..q).try_for_each(|_| {
                        trial
                            .acquire_at(items, ing, prices, depth + 1, Some(item))
                            .map(|_| ())
                    })
                });
                match made {
                    Ok(()) => {
                        let source = Source::Crafted { scheme };
                        trial.steps.push(Step {
                            item,
                            name: name.clone(),
                            quantity: 1,
                            source,
                            ingredient_of: parent,
                        });
                        // Extra copies a scheme makes stay in the budget.
                        if quantity > 1 {
                            *trial.items.entry(item).or_insert(0) += quantity - 1;
                        }
                        options.push((trial.cost(self, prices), trial, source));
                    }
                    Err(e) => reasons.push(format!("craft: {e}")),
                }
            }
        }
        if prices.buy
            && let Some(listing) = prices.listing(items, item)
        {
            let singleton = items.item(item).is_some_and(|i| i.singleton);
            if singleton && self.items.contains_key(&item) {
                // A singleton the account holds (even promised) cannot be bought again.
                reasons.push("singleton already held".into());
            } else {
                if let Some(price) = listing.habs {
                    if self.habs >= price {
                        let mut trial = self.clone();
                        trial.habs -= price;
                        let source = Source::Habs { price };
                        trial.steps.push(Step {
                            item,
                            name: name.clone(),
                            quantity: 1,
                            source,
                            ingredient_of: parent,
                        });
                        options.push((price, trial, source));
                    } else {
                        reasons.push(format!("{price} habs, {} left", self.habs));
                    }
                }
                if let Some(price) = listing.crystals {
                    if self.crystals >= price {
                        let mut trial = self.clone();
                        trial.crystals -= price;
                        let source = Source::Crystals { price };
                        trial.steps.push(Step {
                            item,
                            name: name.clone(),
                            quantity: 1,
                            source,
                            ingredient_of: parent,
                        });
                        options.push((price * prices.habs_per_crystal, trial, source));
                    } else {
                        reasons.push(format!("{price} crystals, {} left", self.crystals));
                    }
                }
            }
        } else if prices.buy {
            reasons.push("not sold on the market".into());
        }
        // Cheapest first; on a tie, crafting (it spends resources, not currency).
        let best = options
            .into_iter()
            .min_by_key(|(cost, _, s)| (*cost, !matches!(s, Source::Crafted { .. })));
        match best {
            Some((_, trial, source)) => {
                *self = trial;
                // The copy made is the one promised: a singleton is now held.
                self.items.entry(item).or_insert(0);
                Ok(source)
            }
            None => Err(if reasons.is_empty() {
                format!("{name}: not sold and no scheme")
            } else {
                format!("{name}: {}", reasons.join("; "))
            }),
        }
    }
}

/// A way to craft an item: (scheme id, scheme item id, ingredients summed by item, quantity
/// made).
type Recipe = (i32, i32, Vec<(i32, u32)>, u32);

/// The schemes producing `item`.
fn schemes_of(items: &Items, item: i32) -> Vec<Recipe> {
    let data = items.data();
    data.schemes
        .iter()
        .filter(|s| i32::from(s.result.raw()) == item)
        .filter_map(|s| {
            let id = i32::from(s.id.raw());
            let scheme_item = data
                .items
                .iter()
                .find(|i| i.kind == ItemKind::Scheme && i.params == id.to_string())?;
            let mut ingredients: BTreeMap<i32, u32> = BTreeMap::new();
            for g in s.grid.iter().flatten() {
                *ingredients.entry(i32::from(g.item.raw())).or_insert(0) += g.quantity;
            }
            Some((
                id,
                i32::from(scheme_item.id.raw()),
                ingredients.into_iter().collect(),
                s.quantity.max(1),
            ))
        })
        .collect()
}

/// One leek of an account: its loadout now, and the one proposed (the same to keep it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeekChange {
    /// Leek name.
    pub name: String,
    /// Worn now.
    pub current: Loadout,
    /// Proposed.
    pub target: Loadout,
}

impl LeekChange {
    /// Whether the change takes capital back from some characteristic (a restat potion).
    pub fn needs_restat(&self) -> bool {
        self.target
            .capital
            .iter()
            .any(|(s, &c)| c < self.current.capital.get(s).copied().unwrap_or(0))
            || self
                .current
                .capital
                .iter()
                .any(|(s, &c)| c > 0 && !self.target.capital.contains_key(s))
    }
}

/// The verdict on an account's proposed loadouts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCheck {
    /// Whether the game allows it all and the account can pay for it.
    pub feasible: bool,
    /// Why not (rule errors per leek, missing copies, means short).
    pub problems: Vec<String>,
    /// Acquisitions, in order (ingredients first).
    pub steps: Vec<Step>,
    /// Habs spent.
    pub habs: u64,
    /// Crystals spent.
    pub crystals: u64,
    /// Leeks needing a restat potion.
    pub restats: Vec<String>,
    /// Copies the leeks need beyond the stock, by item (what is acquired).
    pub shortfall: BTreeMap<i32, u32>,
}

/// Checks the loadouts proposed for every leek of an account against the rules and its
/// means: each loadout validated (obtainable items only), the copies of each item the leeks
/// wear against the account's stock (inventory plus what the leeks wear now), singletons at
/// most once per account, the missing copies and the restat potions acquired from one
/// budget.
pub fn check_account(
    items: &Items,
    inventory: &Inventory,
    leeks: &[LeekChange],
    prices: &Prices,
) -> AccountCheck {
    let mut problems = Vec::new();
    for l in leeks {
        let v = validate(
            &l.target,
            items,
            &Policy {
                obtainable_only: true,
            },
        );
        for e in v.errors() {
            problems.push(format!("{}: {e}", l.name));
        }
    }
    let worn: Vec<&Loadout> = leeks.iter().map(|l| &l.current).collect();
    let stock = inventory.stock(&worn);
    let mut need: BTreeMap<i32, u32> = BTreeMap::new();
    for l in leeks {
        for id in equipment(&l.target) {
            *need.entry(id).or_insert(0) += 1;
        }
    }
    let mut budget = Budget::new(&stock);
    let mut shortfall = BTreeMap::new();
    // Copies the targets wear are set aside first, so crafts cannot eat them.
    for (&id, &n) in &need {
        let have = stock.count(id);
        let singleton = items.item(id).is_some_and(|i| i.singleton);
        if singleton && n > 1 {
            problems.push(format!(
                "{}: a singleton (one per farmer) worn by {n} leeks",
                items.name(kind_of(items, id), id)
            ));
        }
        let kept = n.min(have);
        if let Some(q) = budget.items.get_mut(&id) {
            *q -= kept;
        }
        if n > have {
            shortfall.insert(id, n - have);
        }
    }
    for (&id, &n) in &shortfall {
        for _ in 0..n {
            if let Err(e) = budget.acquire(items, id, prices) {
                problems.push(format!(
                    "cannot get {}: {e}",
                    items.name(kind_of(items, id), id)
                ));
                break;
            }
        }
    }
    let mut restats = Vec::new();
    for l in leeks.iter().filter(|l| l.needs_restat()) {
        restats.push(l.name.clone());
        if budget.take(RESTAT_ADMIN_POTION) {
            budget.steps.push(Step {
                item: RESTAT_ADMIN_POTION,
                name: items
                    .item(RESTAT_ADMIN_POTION)
                    .map_or_else(|| "potion_restat_admin".into(), |i| i.name.clone()),
                quantity: 1,
                source: Source::Owned,
                ingredient_of: None,
            });
            continue;
        }
        if let Err(e) = budget.acquire(items, RESTAT_POTION, prices) {
            problems.push(format!("{}: restat potion: {e}", l.name));
        }
    }
    AccountCheck {
        feasible: problems.is_empty(),
        problems,
        habs: budget.habs_spent(&stock),
        crystals: budget.crystals_spent(&stock),
        steps: budget.steps,
        restats,
        shortfall,
    }
}

/// The kind of an equipment item (weapon, chip or component; chip when unknown).
pub fn kind_of(items: &Items, id: i32) -> Kind {
    if items.weapon(id).is_some() {
        Kind::Weapon
    } else if items.component(id).is_some() {
        Kind::Component
    } else {
        Kind::Chip
    }
}

/// Items of `kind` a leek of `level` could wear with the account's means: free copies of the
/// stock not worn by the other leeks, plus what the budget can acquire alone. `others`: the
/// loadouts of the account's other leeks (kept as they are).
pub fn available(
    items: &Items,
    inventory: &Inventory,
    current: &Loadout,
    others: &[&Loadout],
    kind: Kind,
    level: u16,
    prices: &Prices,
) -> Vec<i32> {
    let mut worn: Vec<&Loadout> = others.to_vec();
    worn.push(current);
    let stock = inventory.stock(&worn);
    let mut free = Budget::new(&stock);
    for o in others {
        for id in equipment(o) {
            if let Some(q) = free.items.get_mut(&id) {
                *q = q.saturating_sub(1);
            }
        }
    }
    items
        .available(kind, level, true)
        .into_iter()
        .filter(|&id| {
            let singleton_elsewhere = items.item(id).is_some_and(|i| i.singleton)
                && others.iter().any(|o| equipment(o).any(|x| x == id));
            !singleton_elsewhere && free.clone().acquire(items, id, prices).is_ok()
        })
        .collect()
}

/// Steps merged by (item, source, purpose), quantities summed, first appearance order kept.
pub fn summarise(steps: &[Step]) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for s in steps {
        match out.iter_mut().find(|o| {
            o.item == s.item && o.source == s.source && o.ingredient_of == s.ingredient_of
        }) {
            Some(o) => o.quantity += s.quantity,
            None => out.push(s.clone()),
        }
    }
    out
}
