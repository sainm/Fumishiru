import { useCallback, useEffect, useRef, useState } from "react";
import { Navigate, useSearchParams } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice, Modal } from "../components/ui";
import { useT, type MessageKey } from "../i18n";
import { ApiError, listMembers, updateMemberRole } from "../lib/api";
import type { Me, MemberSummary, Membership } from "../lib/types";

const ROLES = ["OWNER", "ARCHITECT", "DEVELOPER", "TESTER", "VIEWER"] as const;

export function UsersPage({ me, onLoggedOut, onMembershipChange }: { me: Me; onLoggedOut: () => void; onMembershipChange?: () => void }) {
  const [params, setParams] = useSearchParams();
  const projects = me.memberships.filter(({ role }) => role === "OWNER" || role === "ARCHITECT");
  const selected = params.get("project") ?? projects[0]?.project_id;
  const project = projects.find((item) => item.project_id === selected);
  if (!project) return <Navigate to="/" replace />;
  return (
    <AppShell me={me} project={project} active="users" onLoggedOut={onLoggedOut}>
      <ProjectMembers key={project.project_id} projects={projects} project={project}
        userId={me.user_id} onMembershipChange={onMembershipChange}
        onSelect={(id) => setParams({ project: id })} />
    </AppShell>
  );
}

function ProjectMembers({
  projects, project, onSelect, userId, onMembershipChange,
}: {
  userId: string;
  onMembershipChange?: () => void;
  projects: Membership[];
  project: Membership;
  onSelect: (id: string) => void;
}) {
  const { t } = useT();
  const canEdit = project.role === "OWNER";
  const [members, setMembers] = useState<MemberSummary[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [pending, setPending] = useState<{ member: MemberSummary; role: string } | null>(null);
  const sourceOnly = pending && pending.member.role === pending.role;
  const directoryCount = members.filter((m) => m.role_source === "SCIM").length;
  const roleLabel = (role: string) => t(`role.${role}` as MessageKey);
  const activeOwners = members.filter((m) => m.is_active && m.role === "OWNER").length;
  const isLast = (m: MemberSummary) => m.is_active && m.role === "OWNER" && activeOwners === 1;
  const [busy, setBusy] = useState<string | null>(null);

  const [loading, setLoading] = useState(true);
  const generation = useRef(0);
  const load = useCallback(async () => {
    const request = ++generation.current;
    setLoading(true);
    setError(null);
    try {
      const response = await listMembers(project.project_id);
      if (request !== generation.current) return;
      setMembers(response.members);
      setError(null);
    } catch (cause) {
      if (request !== generation.current) return;
      setMembers([]);
      setError(cause);
    } finally {
      if (request === generation.current) setLoading(false);
    }
  }, [project]);

  useEffect(() => {
    void load();
    return () => { ++generation.current; };
  }, [load]);

  async function changeRole(member: MemberSummary, role: string) {
    setPending(null);
    setBusy(member.user_id);
    setNotice(null);
    try {
      const preserveRole = member.role === role;
      await updateMemberRole(project.project_id, member, role);
      setNotice(t(preserveRole ? "users.sourceUpdated" : "users.updated", { name: member.display_name, role: roleLabel(role) }));
      if (!preserveRole && member.user_id === userId && onMembershipChange) {
        onMembershipChange();
        return;
      }
      await load();
    } catch (cause) {
      if (cause instanceof ApiError && cause.code === "CONFLICT_MEMBER_CHANGED") {
        await load();
        setNotice(t("users.changedElsewhere"));
      } else {
        setError(cause);
      }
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
          {!loading && !error && <span className="chip">{members.length}</span>}
        </div>
      </div>

      {!loading && !error && members.length > 0 && (
        <p className="faint" role="status">
          {directoryCount > 0
            ? t("users.manualPending", { count: directoryCount })
            : t("users.manualReady")}
        </p>
      )}
      {pending && (
        <Modal title={t(sourceOnly ? "users.toManual" : "users.confirm")} onClose={() => setPending(null)}>
          <p>{project.project_name} · {pending.member.display_name} ({pending.member.login_id})</p>
          <p><strong>{sourceOnly ? t("users.preserve", { role: roleLabel(pending.role) }) : roleLabel(pending.member.role) + " → " + roleLabel(pending.role)}</strong></p>
          {pending.member.role_source === "SCIM" && <p>{t("users.manualWarning")}</p>}
          {!sourceOnly && pending.role === "OWNER" && <p>{t("users.ownerWarning")}</p>}
          {!sourceOnly && pending.member.user_id === userId && <p>{t("users.selfWarning")}</p>}
          <button className="btn btn-primary" onClick={() => changeRole(pending.member, pending.role)}>
            {t("users.apply")}
          </button>
        </Modal>
      )}
      {notice ? <div className="page-notice" role="status">{notice}</div> : null}
      {error ? <ErrorNotice error={error} onRetry={() => void load()} /> : null}

      <div className="panel">
        <div className="panel-head">
          <span className="panel-title">{t("users.members")}</span>
        </div>
        {loading ? <p className="panel-body" role="status">{t("common.loading")}</p> : error && !members.length ? null : members.length === 0 ? (
          <EmptyState title={t("users.empty")} hint={t("users.noMembersHint")} />
        ) : (
          <div className="table-wrap">
            <table className="data">
              <thead>
                <tr>
                  <th>{t("users.loginId")}</th>
                  <th>{t("users.displayName")}</th>
                  <th>{t("users.email")}</th>
                  <th>{t("users.status")}</th>
                  <th>{t("users.source")}</th>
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
                      {member.role_source === "SCIM" ? (
                        <>
                          <span>{t("users.directory")}</span>
                          {canEdit && (
                            <div><button className="btn btn-sm" disabled={!!busy || !!error}
                              onClick={() => setPending({ member, role: member.role })}>
                              {t("users.toManual")}
                            </button></div>
                          )}
                        </>
                      ) : member.role_source === "MANUAL" ? t("users.manual") : "—"}
                    </td>
                    <td>
                      <select
                        className="select"
                        value={member.role}
                        aria-label={member.display_name + " " + t("users.role")}
                        disabled={!canEdit || !!busy || !!error || isLast(member) || !member.is_active}
                        onChange={(event) => setPending({ member, role: event.target.value })}
                      >
                        {ROLES.map((role) => (
                          <option key={role} value={role}>
                            {t(`role.${role}` as MessageKey)}
                          </option>
                        ))}
                      </select>
                      {canEdit && isLast(member) && <p className="faint">{t("users.lastOwner")}</p>}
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
