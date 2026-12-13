import { useCallback, useEffect, useState } from "react";
import { Navigate, useSearchParams } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice } from "../components/ui";
import { useT, type MessageKey } from "../i18n";
import { listMembers, updateMemberRole } from "../lib/api";
import type { Me, MemberSummary, Membership } from "../lib/types";

const ROLES = ["OWNER", "ARCHITECT", "DEVELOPER", "TESTER", "VIEWER"] as const;

export function UsersPage({ me, onLoggedOut }: { me: Me; onLoggedOut: () => void }) {
  const [params, setParams] = useSearchParams();
  const projects = me.memberships.filter(({ role }) => role === "OWNER" || role === "ARCHITECT");
  const selected = params.get("project") ?? projects[0]?.project_id;
  const project = projects.find((item) => item.project_id === selected);
  if (!project) return <Navigate to="/" replace />;
  return (
    <AppShell me={me} project={project} active="users" onLoggedOut={onLoggedOut}>
      <ProjectMembers key={project.project_id} projects={projects} project={project}
        onSelect={(id) => setParams({ project: id })} />
    </AppShell>
  );
}

function ProjectMembers({
  projects, project, onSelect,
}: {
  projects: Membership[];
  project: Membership;
  onSelect: (id: string) => void;
}) {
  const { t } = useT();
  const canEdit = project.role === "OWNER";
  const [members, setMembers] = useState<MemberSummary[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const response = await listMembers(project.project_id);
      setMembers(response.members);
      setError(null);
    } catch (cause) {
      setError(cause);
    }
  }, [project]);

  useEffect(() => {
    void load();
  }, [load]);

  async function changeRole(member: MemberSummary, role: string) {
    setBusy(member.user_id);
    setNotice(null);
    try {
      await updateMemberRole(project.project_id, member.user_id, role);
      setNotice(t("users.updated", { name: member.display_name, role }));
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(null);
    }
  }

  return (
    <>
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("users.title")}</h1>
          <p className="page-subtitle">{t("users.subtitle")}</p>
        </div>
        <div className="row">
          <select
            className="select"
            aria-label={t("nav.projects")}
            disabled={!!busy}
            value={project.project_id}
            onChange={(event) => onSelect(event.target.value)}
          >
            {projects.map((item) => (
              <option key={item.project_id} value={item.project_id}>
                {item.project_code} / {item.project_name}
              </option>
            ))}
          </select>
          <span className="chip">{members.length}</span>
        </div>
      </div>

      {notice ? <div className="page-notice">{notice}</div> : null}
      {error ? <ErrorNotice error={error} /> : null}

      <div className="panel">
        <div className="panel-head">
          <span className="panel-title">{t("users.members")}</span>
        </div>
        {members.length === 0 ? (
          <EmptyState title={t("users.empty")} hint={t("users.emptyHint")} />
        ) : (
          <div className="table-wrap">
            <table className="data">
              <thead>
                <tr>
                  <th>{t("users.loginId")}</th>
                  <th>{t("users.displayName")}</th>
                  <th>{t("users.email")}</th>
                  <th>{t("users.status")}</th>
                  <th>{t("users.role")}</th>
                </tr>
              </thead>
              <tbody>
                {members.map((member) => (
                  <tr key={member.user_id}>
                    <td className="num">{member.login_id}</td>
                    <td>{member.display_name}</td>
                    <td className="faint">{member.email ?? "—"}</td>
                    <td>{member.is_active ? t("users.active") : t("users.inactive")}</td>
                    <td>
                      <select
                        className="select"
                        value={member.role}
                        aria-label={member.display_name + " " + t("users.role")}
                        disabled={!canEdit || !!busy}
                        onChange={(event) => changeRole(member, event.target.value)}
                      >
                        {ROLES.map((role) => (
                          <option key={role} value={role}>
                            {t(`role.${role}` as MessageKey)}
                          </option>
                        ))}
                      </select>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </>
  );
}
