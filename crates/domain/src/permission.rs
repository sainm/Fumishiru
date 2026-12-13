//! ナレッジ管理用の権限。ロールの大小比較ではなく、行為ごとに判定する。
//! `—`（権限なし）と `読`（読み取りのみ）は違う。`—` は存在自体を見せない。

use serde::{Deserialize, Serialize};

use crate::project::Role;

/// 行為。API のエンドポイント群と 1:1 で対応させる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Permission {
    ProjectSettings,
    DocumentIngest,
    Search,
    OntologyPublish,
    ProviderManage,
    AuditQuery,
}

/// アクセス水準。`None` は「権限なし」。`Read` と混同しない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Access {
    None,
    Read,
    Write,
    /// 承認のみ（自分では公開できず、申請を裁可する）。
    Approve,
}

impl Access {
    pub fn can_read(self) -> bool {
        // `Approve` は読める。承認者は内容を見ないと裁可できない。
        self >= Self::Read
    }

    /// 「自分で書ける」か。`Approve` は**含めない**。
    ///
    /// `Approve` を順序で `Write` の上に置いているのは表示順の都合。
    /// 大小比較で書けると判断すると、承認者が勝手に公開できてしまう。
    pub fn can_write(self) -> bool {
        matches!(self, Self::Write)
    }

    /// 承認できるか（申請を裁可する側）。
    pub fn can_approve(self) -> bool {
        matches!(self, Self::Approve | Self::Write)
    }
}

impl Permission {
    /// 全列挙。`/projects/{pid}/me` が「何ができるか」を返すのに使う。
    pub const ALL: [Permission; 6] = [
        Self::ProjectSettings,
        Self::DocumentIngest,
        Self::Search,
        Self::OntologyPublish,
        Self::ProviderManage,
        Self::AuditQuery,
    ];

    /// API / フロントで使う識別子。`Permission` の serde 表記と一致させる。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProjectSettings => "PROJECT_SETTINGS",
            Self::DocumentIngest => "DOCUMENT_INGEST",
            Self::Search => "SEARCH",
            Self::OntologyPublish => "ONTOLOGY_PUBLISH",
            Self::ProviderManage => "PROVIDER_MANAGE",
            Self::AuditQuery => "AUDIT_QUERY",
        }
    }

    /// この行為が書ける権限を持つか。
    pub fn writable_by(self, role: Role) -> bool {
        self.access_for(role).can_write()
    }

    pub fn access_for(self, role: Role) -> Access {
        use Access::{None, Read, Write};
        use Permission::*;
        use Role::*;

        match self {
            ProjectSettings => match role {
                Owner => Write,
                _ => Read,
            },
            DocumentIngest => match role {
                Owner | Architect | Developer => Write,
                Tester | Viewer => Read,
            },
            Search => Read,
            OntologyPublish => match role {
                Owner => Write,
                Architect => Access::Approve,
                Developer | Tester | Viewer => None,
            },
            ProviderManage => match role {
                Owner => Write,
                Architect | Developer | Tester | Viewer => None,
            },
            AuditQuery => match role {
                Owner => Write,
                Architect => Read,
                Developer | Tester | Viewer => None,
            },
        }
    }

    pub fn is_allowed(self, role: Role) -> bool {
        self.access_for(role) != Access::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Role::*;

    #[test]
    fn only_knowledge_and_administration_permissions_are_advertised() {
        assert_eq!(
            Permission::ALL.map(Permission::as_str),
            [
                "PROJECT_SETTINGS",
                "DOCUMENT_INGEST",
                "SEARCH",
                "ONTOLOGY_PUBLISH",
                "PROVIDER_MANAGE",
                "AUDIT_QUERY"
            ]
        );
        for role in [Tester, Viewer] {
            assert_eq!(Permission::DocumentIngest.access_for(role), Access::Read);
        }
        for role in [Owner, Architect, Developer] {
            assert!(Permission::DocumentIngest.writable_by(role));
        }
    }

    #[test]
    fn only_owner_manages_providers() {
        assert!(Permission::ProviderManage.is_allowed(Owner));
        for r in [Architect, Developer, Tester, Viewer] {
            assert!(!Permission::ProviderManage.is_allowed(r), "{r:?}");
        }
    }

    #[test]
    fn architect_approves_ontology_but_does_not_publish() {
        assert_eq!(
            Permission::OntologyPublish.access_for(Architect),
            Access::Approve
        );
        assert!(!Permission::OntologyPublish
            .access_for(Architect)
            .can_write());
        assert!(Permission::OntologyPublish.access_for(Owner).can_write());
    }

    #[test]
    fn everyone_can_search() {
        for r in [Owner, Architect, Developer, Tester, Viewer] {
            assert!(Permission::Search.is_allowed(r), "{r:?}");
        }
    }
}
