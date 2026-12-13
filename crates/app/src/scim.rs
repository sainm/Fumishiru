//! SCIM 2.0 と IdP グループ→ロール同期のユースケース。

use domain::{ProjectId, Role, UserId};
#[cfg(test)]
use uuid::Uuid;

use crate::auth::AuthError;
use crate::{App, AppError};
use contracts::ErrorCode;
use std::collections::BTreeMap;

fn rank(role: Role) -> u8 {
    match role {
        Role::Viewer => 0,
        Role::Tester => 1,
        Role::Developer => 2,
        Role::Architect => 3,
        Role::Owner => 4,
    }
}

impl App {
    pub async fn list_scim_users(&self) -> Result<Vec<store::ScimUserRow>, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let users = self.store().list_scim_users(&mut tx).await?;
        store::commit(tx).await?;
        Ok(users)
    }

    pub async fn find_scim_user(
        &self,
        id: UserId,
    ) -> Result<Option<store::ScimUserRow>, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let user = self.store().find_scim_user(&mut tx, id).await?;
        store::commit(tx).await?;
        Ok(user)
    }

    pub async fn create_scim_user(
        &self,
        login_id: &str,
        display_name: &str,
        email: Option<&str>,
        active: bool,
    ) -> Result<store::ScimUserRow, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let user = self
            .store()
            .create_scim_user(&mut tx, login_id, display_name, email, active)
            .await?
            .ok_or(AuthError::Duplicate)?;
        store::commit(tx).await?;
        Ok(user)
    }

    /// 観測したユーザー版と比較し、属性更新・資格情報の失効をまとめて確定する。
    pub async fn update_scim_user(
        &self,
        current: &store::ScimUserRow,
        display_name: &str,
        email: Option<&str>,
        active: bool,
    ) -> Result<store::ScimUserRow, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let updated = self
            .store()
            .update_scim_user(&mut tx, current, display_name, email, active)
            .await?
            .ok_or(AuthError::VersionChanged)?;
        if !active {
            self.store().revoke_credentials(&mut tx, current.id).await?;
        }
        store::commit(tx).await?;
        Ok(updated)
    }

    pub async fn list_scim_groups(&self) -> Result<Vec<store::ScimGroupRow>, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let groups = self.store().list_scim_groups(&mut tx).await?;
        store::commit(tx).await?;
        Ok(groups)
    }

    pub async fn save_scim_group(
        &self,
        current: Option<&store::ScimGroupRow>,
        external_id: &str,
        display_name: &str,
        role: Role,
        members: &[UserId],
    ) -> Result<store::ScimGroupRow, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.lock_directory_project(&mut tx).await?;
        let id = self
            .store()
            .save_scim_group(&mut tx, current, external_id, display_name, role, members)
            .await?
            .ok_or(if current.is_some() {
                AuthError::VersionChanged
            } else {
                AuthError::Duplicate
            })?;
        self.reconcile_scim_group_roles(&mut tx, project).await?;
        let updated = self
            .store()
            .list_scim_groups(&mut tx)
            .await?
            .into_iter()
            .find(|group| group.id == id)
            .ok_or(AuthError::VersionChanged)?;
        store::commit(tx).await?;
        Ok(updated)
    }

    pub async fn delete_scim_group(&self, current: &store::ScimGroupRow) -> Result<(), AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.lock_directory_project(&mut tx).await?;
        if !self.store().delete_scim_group(&mut tx, current).await? {
            return Err(AuthError::VersionChanged);
        }
        self.reconcile_scim_group_roles(&mut tx, project).await?;
        store::commit(tx).await?;
        Ok(())
    }

    async fn lock_directory_project(&self, tx: &mut store::Tx<'_>) -> Result<ProjectId, AuthError> {
        let project = self
            .store()
            .first_project_id(tx)
            .await?
            .ok_or(AuthError::DirectoryScope)?;
        self.store().lock_role_changes(tx, project).await?;
        Ok(project)
    }

    pub async fn list_members(
        &self,
        project: ProjectId,
    ) -> Result<Vec<store::MemberRow>, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let members = self.store().list_members(&mut tx, project).await?;
        store::commit(tx).await?;
        Ok(members)
    }

    pub async fn set_member_role(
        &self,
        project: ProjectId,
        actor: UserId,
        user: UserId,
        role: Role,
        trace_id: &str,
    ) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_role_changes(&mut tx, project).await?;
        let members = self.store().list_members(&mut tx, project).await?;
        let owners: Vec<_> = members
            .iter()
            .filter(|m| m.is_active && m.role == Role::Owner)
            .map(|m| m.user_id)
            .collect();
        if !owners.contains(&actor) {
            return Err(AppError::Forbidden("Owner 権限が必要です".into()));
        }
        let target = members
            .iter()
            .find(|m| m.user_id == user)
            .ok_or(AppError::NotFound(ErrorCode::NotFound))?;
        if !keeps_active_owner(&owners, user, role) {
            return Err(AppError::Validation(
                "先に別の有効な Owner を指定してください".into(),
            ));
        }
        self.store()
            .upsert_member_role(&mut tx, project, user, role, "MANUAL")
            .await?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: actor.to_string(),
                    action: "project.member.role_changed".into(),
                    target_type: Some("project_member".into()),
                    target_id: Some(user.to_string()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail: serde_json::json!({
                        "previous_role": target.role.as_str(), "role": role.as_str(),
                        "source": "MANUAL"
                    }),
                    trace_id: Some(trace_id.to_owned()),
                },
            )
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    /// ログイン時は IdP の所属と SCIM の明示的な所属を合わせて評価する。
    /// MANUAL と OWNER は上書きせず、未所属ユーザーへの新規付与もしない。
    pub async fn sync_group_roles(
        &self,
        user: UserId,
        provider: &str,
        groups: &[String],
    ) -> Result<Option<Role>, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.lock_directory_project(&mut tx).await?;
        let roles = self
            .store()
            .group_roles(&mut tx, provider, groups, user)
            .await?;
        let best = roles.into_iter().max_by_key(|role| rank(*role));
        let current = self.store().role_in(&mut tx, user, project).await?;
        if let Some(role) = best.or_else(|| current.map(|_| Role::Viewer)) {
            self.store()
                .upsert_member_role(&mut tx, project, user, role, "SCIM")
                .await?;
        }
        let effective = self.store().role_in(&mut tx, user, project).await?;
        store::commit(tx).await?;
        Ok(effective)
    }

    /// 最終グループ削除時も空集合として再計算し、グループと同じ tx で確定する。
    async fn reconcile_scim_group_roles(
        &self,
        tx: &mut store::Tx<'_>,
        project: ProjectId,
    ) -> Result<(), AuthError> {
        let groups = self.store().list_scim_groups(tx).await?;
        let members = self.store().scim_sourced_members(tx, project).await?;
        let targets = directory_targets(
            members,
            groups
                .iter()
                .flat_map(|g| g.members.iter().map(move |m| (m.id, g.role))),
        );
        for (user, role) in targets {
            self.store()
                .upsert_member_role(tx, project, user, role, "SCIM")
                .await?;
        }
        Ok(())
    }
}

fn keeps_active_owner(owners: &[UserId], target: UserId, role: Role) -> bool {
    role == Role::Owner || owners.iter().any(|id| *id != target)
}

fn directory_targets(
    members: Vec<(UserId, Role)>,
    grants: impl IntoIterator<Item = (UserId, Role)>,
) -> BTreeMap<UserId, Role> {
    let mut targets: BTreeMap<_, _> = members.iter().map(|(id, _)| (*id, Role::Viewer)).collect();
    for (id, role) in grants {
        let entry = targets.entry(id).or_insert(role);
        if rank(role) > rank(*entry) {
            *entry = role;
        }
    }
    for (id, current) in members {
        if current == Role::Owner || targets.get(&id) == Some(&current) {
            targets.remove(&id);
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_reconciliation_preserves_owner_and_selects_remaining_role() {
        let a = UserId(Uuid::new_v4());
        let b = UserId(Uuid::new_v4());
        let c = UserId(Uuid::new_v4());
        let grants = [(b, Role::Viewer), (b, Role::Architect), (c, Role::Tester)];
        let targets = directory_targets(vec![(a, Role::Owner), (b, Role::Tester)], grants);
        assert_eq!(
            targets,
            BTreeMap::from([(b, Role::Architect), (c, Role::Tester)])
        );
        assert_eq!(
            directory_targets(vec![(a, Role::Owner), (b, Role::Architect)], []),
            BTreeMap::from([(b, Role::Viewer)])
        );
        assert!(keeps_active_owner(&[a, b], a, Role::Developer));
        assert!(keeps_active_owner(&[b], b, Role::Owner));
    }
}
