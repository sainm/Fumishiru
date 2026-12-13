//! SCIM 2.0 と IdP グループ→ロール同期のユースケース。

use domain::{ProjectId, Role, UserId};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::AuthError;
use crate::{App, AppError};
use contracts::ErrorCode;
use std::collections::{BTreeMap, BTreeSet};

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
    pub async fn page_scim_users(
        &self,
        name: Option<&str>,
        offset: i64,
        count: i64,
    ) -> Result<(i64, Vec<store::ScimUserRow>), AuthError> {
        let mut tx = self.store().begin_directory_read().await?;
        let users = self
            .store()
            .page_scim_users(&mut tx, name, offset, count)
            .await?;
        store::commit(tx).await?;
        Ok(users)
    }

    async fn directory_audit(
        &self,
        tx: &mut store::Tx<'_>,
        project: Option<ProjectId>,
        trace: &str,
        action: &str,
        target: (&str, Uuid),
        detail: Value,
    ) -> Result<(), AuthError> {
        self.store()
            .append_audit(
                tx,
                &store::AuditDraft {
                    project_id: project.map(|p| p.0),
                    actor_type: "SYSTEM".into(),
                    actor_id: if action.starts_with("oidc.") {
                        "OIDC"
                    } else {
                        "SCIM"
                    }
                    .into(),
                    action: action.into(),
                    target_type: Some(target.0.into()),
                    target_id: Some(target.1.to_string()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail,
                    trace_id: Some(trace.into()),
                },
            )
            .await?;
        Ok(())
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
        trace: &str,
    ) -> Result<store::ScimUserRow, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let user = self
            .store()
            .create_scim_user(&mut tx, login_id, display_name, email, active)
            .await?
            .ok_or(AuthError::Duplicate)?;
        self.directory_audit(
            &mut tx,
            None,
            trace,
            "scim.user.created",
            ("user", user.id.0),
            json!({"active":active}),
        )
        .await?;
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
        trace: &str,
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
        self.directory_audit(&mut tx,None,trace,"scim.user.updated",("user",current.id.0),json!({
            "previous_active":current.is_active,"active":active,"version":updated.version,
            "email_changed":current.email.as_deref()!=email,"display_name_changed":current.display_name!=display_name
        })).await?;
        store::commit(tx).await?;
        Ok(updated)
    }

    pub async fn delete_scim_user(
        &self,
        current: &store::ScimUserRow,
        trace: &str,
    ) -> Result<(), AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let version = self
            .store()
            .tombstone_scim_user(&mut tx, current)
            .await?
            .ok_or(AuthError::VersionChanged)?;
        self.directory_audit(
            &mut tx,
            None,
            trace,
            "scim.user.deleted",
            ("user", current.id.0),
            json!({"previous_active": current.is_active, "version":version}),
        )
        .await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub async fn page_scim_groups(
        &self,
        name: Option<&str>,
        offset: i64,
        count: i64,
    ) -> Result<(i64, Vec<store::ScimGroupRow>), AuthError> {
        let mut tx = self.store().begin_directory_read().await?;
        let groups = self
            .store()
            .page_scim_groups(&mut tx, name, offset, count)
            .await?;
        store::commit(tx).await?;
        Ok(groups)
    }

    pub async fn find_scim_group(
        &self,
        id: Uuid,
    ) -> Result<Option<store::ScimGroupRow>, AuthError> {
        let mut tx = self.store().begin_directory_read().await?;
        let group = self.store().find_scim_group(&mut tx, id).await?;
        store::commit(tx).await?;
        Ok(group)
    }

    pub async fn save_scim_group(
        &self,
        current: Option<&store::ScimGroupRow>,
        identity: (&str, &str),
        display_name: &str,
        role: Role,
        members: &[UserId],
        trace: &str,
    ) -> Result<store::ScimGroupRow, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.lock_directory_project(&mut tx).await?;
        if !self.store().lock_directory_users(&mut tx, members).await? {
            return Err(AuthError::UnknownMember);
        }
        let id = self
            .store()
            .save_scim_group(&mut tx, current, identity, display_name, role, members)
            .await?
            .ok_or(if current.is_some() {
                AuthError::VersionChanged
            } else {
                AuthError::Duplicate
            })?;
        let before: BTreeSet<_> = current
            .into_iter()
            .flat_map(|g| g.members.iter().map(|m| m.id))
            .collect();
        let after: BTreeSet<_> = members.iter().copied().collect();
        let affected = if current.is_some_and(|g| g.role != role) {
            before.union(&after).copied().collect()
        } else {
            before.symmetric_difference(&after).copied().collect()
        };
        self.reconcile_scim_group_roles(&mut tx, project, trace, &affected)
            .await?;
        let updated = self
            .store()
            .find_scim_group(&mut tx, id)
            .await?
            .ok_or(AuthError::VersionChanged)?;
        self.directory_audit(&mut tx,Some(project),trace,if current.is_some() {"scim.group.updated"} else {"scim.group.created"},("group",id),json!({
            "previous_role":current.map(|g|g.role.as_str()),"role":role.as_str(),"version":updated.version,
            "previous_count":current.map(|g|g.members.len()), "count":updated.members.len()
        })).await?;
        store::commit(tx).await?;
        Ok(updated)
    }

    pub async fn delete_scim_group(
        &self,
        current: &store::ScimGroupRow,
        trace: &str,
    ) -> Result<(), AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.lock_directory_project(&mut tx).await?;
        if !self.store().delete_scim_group(&mut tx, current).await? {
            return Err(AuthError::VersionChanged);
        }
        let affected = current.members.iter().map(|m| m.id).collect();
        self.reconcile_scim_group_roles(&mut tx, project, trace, &affected)
            .await?;
        self.directory_audit(
            &mut tx,
            Some(project),
            trace,
            "scim.group.deleted",
            ("group", current.id),
            json!({"previous_role":current.role.as_str(),"previous_count":current.members.len()}),
        )
        .await?;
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
        request: contracts::UpdateMemberRoleRequest,
        trace_id: &str,
    ) -> Result<(), AppError> {
        let role = request.role;
        if !matches!(request.expected_role_source.as_str(), "SCIM" | "MANUAL")
            || (request.preserve_role
                && (request.expected_role != role || request.expected_role_source != "SCIM"))
        {
            return Err(AppError::Validation(
                "変更前のロールと設定元を確認してください".into(),
            ));
        }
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
        // プロジェクトロック取得後、手動変更と同期からの切替を同じ条件で判定。
        if target.role != request.expected_role
            || target.role_source != request.expected_role_source
        {
            return Err(AppError::Conflict(ErrorCode::ConflictMemberChanged));
        }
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
                        "previous_source":target.role_source,"source": "MANUAL"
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
        trace: &str,
    ) -> Result<Option<Role>, AuthError> {
        let mut tx = self.store().begin_unscoped().await?;
        let project = self.lock_directory_project(&mut tx).await?;
        let roles = self
            .store()
            .group_roles(&mut tx, provider, groups, user)
            .await?;
        let best = roles.into_iter().max_by_key(|role| rank(*role));
        let current = self.store().role_in(&mut tx, user, project).await?;
        if let Some(role) = current.map(|_| best.unwrap_or(Role::Viewer)) {
            if self
                .store()
                .upsert_member_role(&mut tx, project, user, role, "SCIM")
                .await?
            {
                self.directory_audit(
                    &mut tx,
                    Some(project),
                    trace,
                    "oidc.member.role_changed",
                    ("project_member", user.0),
                    json!({"previous_role":current.map(|r|r.as_str()),"role":role.as_str()}),
                )
                .await?;
            }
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
        trace: &str,
        affected: &BTreeSet<UserId>,
    ) -> Result<(), AuthError> {
        // 他の所属（例: OIDC ログインで付与された権限）に触れない。
        if affected.is_empty() {
            return Ok(());
        }
        let groups = self.store().list_scim_groups(tx).await?;
        let mut members = self.store().scim_sourced_members(tx, project).await?;
        members.retain(|(id, _)| affected.contains(id));
        let previous: BTreeMap<_, _> = members.iter().copied().collect();
        let targets = directory_targets(
            members,
            groups
                .iter()
                .flat_map(|g| g.members.iter().map(move |m| (m.id, g.role)))
                .filter(|(id, _)| affected.contains(id)),
        );
        for (user, role) in targets {
            if self
                .store()
                .upsert_member_role(tx, project, user, role, "SCIM")
                .await?
            {
                self.directory_audit(tx,Some(project),trace,"scim.member.role_changed",("project_member",user.0),json!({"previous_role":previous.get(&user).map(|r|r.as_str()),"role":role.as_str()})).await?;
            }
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
