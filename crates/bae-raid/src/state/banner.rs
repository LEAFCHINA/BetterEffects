//! Priority banner selection, bounded dismissal tracking, and badge counters.

use bae_model::PrimPath;

use super::RaidState;
use super::types::{MAX_DISMISSED_BANNERS, PriorityBanner};

impl RaidState {
    /// Select the single highest-priority undismissed banner for the active composition.
    ///
    /// Precedence: `Summon > ReadyCheck > MissingPlugins > CompCaution`.
    pub fn priority_banner(
        &self,
        active_comp: Option<&PrimPath>,
        active_comp_ae_id: Option<i32>,
    ) -> Option<PriorityBanner> {
        if let Some(summon) = &self.active_summon
            && summon.client_id != self.local_client_id
        {
            let key = format!("summon:{}", summon.id);
            if !self.dismissed_banners.contains(&key) {
                return Some(PriorityBanner::Summon {
                    dismiss_key: key,
                    summon: summon.clone(),
                });
            }
        }
        if let Some(check) = &self.active_ready_check {
            let key = format!("ready_check:{}", check.check_id);
            if !self.dismissed_banners.contains(&key) {
                return Some(PriorityBanner::ReadyCheck {
                    dismiss_key: key,
                    check: check.clone(),
                });
            }
        }
        if let Some(first) = self.plugin_report.required_missing.first() {
            let mut ids: Vec<&str> = self
                .plugin_report
                .required_missing
                .iter()
                .map(|m| m.id.as_str())
                .collect();
            ids.sort_unstable();
            let key = format!("missing_plugins:{}", ids.join(","));
            if !self.dismissed_banners.contains(&key) {
                let names = self
                    .plugin_report
                    .required_missing
                    .iter()
                    .map(|m| m.display_name.clone())
                    .collect();
                return Some(PriorityBanner::MissingPlugins {
                    dismiss_key: key,
                    count: self.plugin_report.required_missing.len(),
                    first_anchor: first.first_anchor.clone(),
                    names,
                });
            }
        }
        for peer in self.peers.values() {
            let Some(status) = &peer.status else {
                continue;
            };
            if status.auto || !status.caution {
                continue;
            }
            let matches_ae_id = active_comp_ae_id.is_some()
                && status.busy_comp_ae_id.is_some()
                && active_comp_ae_id == status.busy_comp_ae_id;
            let matches_path = active_comp
                .zip(status.busy_comp_path.as_deref())
                .is_some_and(|(active, busy)| active.as_str() == busy);
            if matches_ae_id || matches_path {
                let key = format!("caution:{}:{}", peer.client_id, status.updated_ms);
                if !self.dismissed_banners.contains(&key) {
                    return Some(PriorityBanner::CompCaution {
                        dismiss_key: key,
                        peer_name: peer.name.clone(),
                        status: status.clone(),
                    });
                }
            }
        }
        None
    }

    /// Dismiss a banner by its `dismiss_key`, evicting oldest keys past [`MAX_DISMISSED_BANNERS`].
    pub fn dismiss_banner(&mut self, key: impl Into<String>) {
        let key = key.into();
        if !self.dismissed_banners.insert(key.clone()) {
            return;
        }
        self.dismissed_banner_order.push_back(key);
        while self.dismissed_banner_order.len() > MAX_DISMISSED_BANNERS {
            if let Some(old) = self.dismissed_banner_order.pop_front() {
                self.dismissed_banners.remove(&old);
            }
        }
    }

    /// Clear unread counters for comms messages and pings.
    pub fn mark_comms_read(&mut self) {
        self.unread_comms = 0;
        self.unread_pings = 0;
    }

    /// Total badge count covering unread comms/pings and live ready-check/summon items.
    pub fn total_badge_count(&self) -> usize {
        let ready_active = self.active_ready_check.as_ref().is_some_and(|c| {
            !self
                .dismissed_banners
                .contains(&format!("ready_check:{}", c.check_id))
        });
        let summon_active = self.active_summon.as_ref().is_some_and(|s| {
            s.client_id != self.local_client_id
                && !self.dismissed_banners.contains(&format!("summon:{}", s.id))
        });
        self.unread_comms
            .saturating_add(self.unread_pings)
            .saturating_add(usize::from(ready_active))
            .saturating_add(usize::from(summon_active))
    }
}
