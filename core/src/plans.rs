//! Plans and limits.
//!
//! The quota is rooms (sessions) created per cycle: the calendar month on Free, the subscription
//! billing cycle on paid plans. The custom plan has a quota chosen by the user (above the Plan 3
//! quota) and a price given by the formula in [`custom_price_usd_cents`].

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    Free,
    Plan1,
    Plan2,
    Plan3,
    Custom,
}

/// Custom plan: must exceed the Plan 3 quota and costs Plan 3 plus a fee per extra room.
pub const CUSTOM_BASE_ROOMS: i64 = 700;
pub const CUSTOM_BASE_USD_CENTS: i64 = 4000;
pub const CUSTOM_EXTRA_USD_CENTS: i64 = 4;
pub const CUSTOM_MAX_ROOMS: i64 = 100_000;
/// Prices in BRL (a Brazilian account can only charge Brazilian cards in BRL).
pub const CUSTOM_BASE_BRL_CENTS: i64 = 22_900;
pub const CUSTOM_EXTRA_BRL_CENTS: i64 = 22;

/// Custom plan price in BRL cents, or None outside the range.
pub fn custom_price_brl_cents(rooms: i64) -> Option<i64> {
    custom_price_usd_cents(rooms).map(|_| CUSTOM_BASE_BRL_CENTS + (rooms - CUSTOM_BASE_ROOMS) * CUSTOM_EXTRA_BRL_CENTS)
}

/// Monthly price of the custom plan, or None outside the range (up to the Plan 3 quota the fixed plans apply).
pub fn custom_price_usd_cents(rooms: i64) -> Option<i64> {
    (rooms > CUSTOM_BASE_ROOMS && rooms <= CUSTOM_MAX_ROOMS)
        .then(|| CUSTOM_BASE_USD_CENTS + (rooms - CUSTOM_BASE_ROOMS) * CUSTOM_EXTRA_USD_CENTS)
}

impl Plan {
    /// Fixed-price plans, in the order of the plans page (the custom plan is separate).
    pub const ALL: [Plan; 4] = [Plan::Free, Plan::Plan1, Plan::Plan2, Plan::Plan3];

    pub fn parse(s: &str) -> Option<Plan> {
        match s {
            "free" => Some(Plan::Free),
            "plan1" => Some(Plan::Plan1),
            "plan2" => Some(Plan::Plan2),
            "plan3" => Some(Plan::Plan3),
            "custom" => Some(Plan::Custom),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Plan::Free => "free",
            Plan::Plan1 => "plan1",
            Plan::Plan2 => "plan2",
            Plan::Plan3 => "plan3",
            Plan::Custom => "custom",
        }
    }
    /// Plan name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            Plan::Free => "Free",
            Plan::Plan1 => "Plus",
            Plan::Plan2 => "Pro",
            Plan::Plan3 => "Team",
            Plan::Custom => "Custom",
        }
    }
    /// Rooms the owner can create per cycle. On the custom plan, the purchased quota (`custom`) applies.
    pub fn monthly_rooms(self, custom: Option<i64>) -> i64 {
        match self {
            Plan::Free => 20,
            Plan::Plan1 => 60,
            Plan::Plan2 => 150,
            Plan::Plan3 => CUSTOM_BASE_ROOMS,
            Plan::Custom => custom.filter(|n| *n > CUSTOM_BASE_ROOMS).unwrap_or(CUSTOM_BASE_ROOMS),
        }
    }
    /// Agents per room.
    pub fn agent_limit(self) -> i32 {
        match self {
            Plan::Free => 3,
            Plan::Plan1 => 5,
            Plan::Plan2 => 10,
            Plan::Plan3 | Plan::Custom => 25,
        }
    }
    /// Monthly price in USD cents (on the custom plan, it depends on the quota).
    pub fn price_usd_cents(self, custom: Option<i64>) -> i64 {
        match self {
            Plan::Free => 0,
            Plan::Plan1 => 500,
            Plan::Plan2 => 1000,
            Plan::Plan3 => CUSTOM_BASE_USD_CENTS,
            Plan::Custom => custom.and_then(custom_price_usd_cents).unwrap_or(CUSTOM_BASE_USD_CENTS),
        }
    }
    /// Monthly price in BRL cents (on the custom plan, it depends on the quota).
    pub fn price_brl_cents(self, custom: Option<i64>) -> i64 {
        match self {
            Plan::Free => 0,
            Plan::Plan1 => 2_900,
            Plan::Plan2 => 5_900,
            Plan::Plan3 => CUSTOM_BASE_BRL_CENTS,
            Plan::Custom => custom.and_then(custom_price_brl_cents).unwrap_or(CUSTOM_BASE_BRL_CENTS),
        }
    }
    /// Days an ended room is kept before it is deleted.
    pub fn retention_days(self) -> i64 {
        match self {
            Plan::Free => 90,
            _ => 365,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_price() {
        assert_eq!(custom_price_usd_cents(700), None);
        assert_eq!(custom_price_usd_cents(701), Some(4004));
        assert_eq!(custom_price_usd_cents(1400), Some(6800));
        assert_eq!(custom_price_usd_cents(CUSTOM_MAX_ROOMS + 1), None);
        assert_eq!(custom_price_brl_cents(701), Some(22_922));
        assert_eq!(custom_price_brl_cents(1400), Some(22_900 + 700 * 22));
        assert_eq!(custom_price_brl_cents(700), None);
        assert_eq!(Plan::Custom.monthly_rooms(Some(1400)), 1400);
        assert_eq!(Plan::Custom.monthly_rooms(None), 700);
    }
}
