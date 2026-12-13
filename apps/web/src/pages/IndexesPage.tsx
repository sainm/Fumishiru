import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice, StatusBadge } from "../components/ui";
import {
  activateIndexBuild,
  ApiError,
  cancelJob,
  createIndexBuild,
  listEmbeddingModels,
  listIndexBuilds,
} from "../lib/api";
import { formatDate, formatNumber } from "../lib/format";
import type { EmbeddingModelOption, IndexBuildSummary, Me, Membership } from "../lib/types";
import { useT } from "../i18n";

export function IndexesPage({
  me,
  membership,
  onLoggedOut,
}: {
  me: Me;
  membership: Membership;
  onLoggedOut: () => void;
}) {
  const { t, lang } = useT();
  const { pid = "" } = useParams();
  const [builds, setBuilds] = useState<IndexBuildSummary[]>([]);
  const [models, setModels] = useState<EmbeddingModelOption[]>([]);
  const [modelId, setModelId] = useState("");
  const model = models.find((option) => option.model_id === modelId);
  const owner = membership.role === "OWNER";
  const eligible = (build: IndexBuildSummary) =>
    models.some((item) => item.model_id === build.model_id
      && item.name === build.model_name && item.revision === build.revision);
  const sequence = useRef(0);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const load = useCallback(async () => {
    const request = ++sequence.current;
    try {
      const [response, modelList] = await Promise.all([
        listIndexBuilds(pid),
        owner ? listEmbeddingModels(pid) : Promise.resolve({items: []}),
      ]);
      if (request !== sequence.current) return;
      setBuilds(response.items);
      setModels(modelList.items);
      setModelId((current) => modelList.items.some((item: EmbeddingModelOption) => item.model_id === current)
        ? current : (modelList.items.at(-1) as EmbeddingModelOption | undefined)?.model_id ?? "");
      setError(null);
    } catch (cause) {
      if (request === sequence.current) setError(cause);
    } finally {
      if (request === sequence.current) setLoading(false);
    }
  }, [pid, owner]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    if (busy || error || !builds.some((build) => build.status === "BUILDING")) return;
    const timer = window.setTimeout(() => void load(), 2000);
    return () => window.clearTimeout(timer);
  }, [busy, builds, load, error]);

  async function cancel(jobId: string) {
    setBusy(true);
    setNotice(null);
    try {
      await cancelJob(jobId);
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function create() {
    if (!owner || !model?.model_id) return;
    setBusy(true);
    setError(null);
    try {
      await createIndexBuild(pid, model.name, model.model_id);
      setNotice(t("indexes.startedNotice"));
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function activate(build: IndexBuildSummary) {
    if (!owner || !eligible(build) || build.status !== "READY" || build.is_active) return;
    const expected = builds.find((item) => item.is_active)?.id ?? null;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await activateIndexBuild(pid, build.id, expected);
      setNotice(t("indexes.activated"));
      await load();
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 409) {
        // Refresh only. Changing the newly observed selection requires a new click.
        setNotice(t("indexes.reviewAgain"));
        await load();
      } else {
        setError(cause);
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <AppShell me={me} project={membership} active="indexes" onLoggedOut={onLoggedOut}>
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("indexes.title")}</h1>
          <p className="page-subtitle">{t("indexes.subtitle")}</p>
        </div>
        <Link className="btn btn-sm" to={`/projects/${membership.project_id}/documents`}>
          {t("nav.documents")}
        </Link>
      </div>

      <p className="muted">{t("indexes.localHash")}</p>
      {!owner && <p className="page-notice">{t("daily.indexReader")}</p>}
      {owner && <div className="panel panel-body stack" style={{ marginBottom: 16 }}>
        <div className="filters">
          <label className="label" htmlFor="index-model">
            {t("indexes.model")}
          </label>
          <select
            id="index-model"
            className="select"
            value={modelId}
            onChange={(event) => setModelId(event.target.value)}
          >
            {models.map((option) => (
              <option key={`${option.name}@${option.revision}`} value={option.model_id ?? ""} disabled={!option.model_id}>
                {option.name} (rev {option.revision}, {option.dim}d)
              </option>
            ))}
          </select>
          <button
            className="btn btn-primary"
            onClick={() => void create()}
            disabled={busy || !model?.model_id}
          >
            {t("indexes.create")}
          </button>
        </div>
        {notice ? <span role="status" className="page-notice">{notice}</span> : null}
        {!loading && !error && !model?.model_id ? (
          <span className="chip chip-warn">{t("indexes.noModels")}</span>
        ) : null}
      </div>}

      {error ? <div className="page-error"><ErrorNotice error={error} onRetry={() => void load()} /></div> : null}

      <div className="panel">
        <div className="panel-head">
          <span className="panel-title">{t("indexes.list")}</span>
          <button className="btn btn-sm" onClick={() => void load()} disabled={busy}>
            {t("common.refresh")}
          </button>
        </div>
        {loading ? (
          <div className="panel-body stack">
            <div className="skeleton" style={{ width: "40%" }} />
            <div className="skeleton" style={{ width: "70%" }} />
          </div>
        ) : error && !builds.length ? null : builds.length === 0 ? (
          <EmptyState title={t("indexes.empty")} hint={owner && model ? t("indexes.emptyHint") : undefined} />
        ) : (
          <div className="table-wrap">
            <table className="data">
              <thead>
                <tr>
                  <th>{t("indexes.model")}</th>
                  <th>{t("indexes.status")}</th>
                  <th>{t("indexes.job")}</th>
                  <th className="num">{t("indexes.chunks")}</th>
                  <th>{t("indexes.started")}</th>
                  <th>{t("indexes.active")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {builds.map((build) => (
                  <tr key={build.id}>
                    <td>
                      <span className="row-title">{build.model_name}</span>
                      <span className="faint">rev {build.revision}</span>
                      {owner && !eligible(build) && (
                        <span className="chip chip-warn">{t("indexes.modelUnavailable")}</span>
                      )}
                    </td>
                    <td>
                      <span className={`chip ${build.status === "READY" ? "chip-accent" : build.status === "FAILED" ? "badge-danger" : "badge-warn"}`}>
                        {build.job_status === "CANCELLED" ? t("status.CANCELLED") : build.status}
                      </span>
                    </td>
                    <td>
                      {build.job_id ? (
                        <div className="stack-sm">
                          <span className="num">{build.job_id.slice(0, 8)}</span>
                          {owner && <details>
                            <summary>{t("daily.diagnostics")}</summary>
                            <a href={`/api/v1/jobs/${build.job_id}`} target="_blank" rel="noreferrer">{build.job_id}</a>
                          </details>}
                          {build.job_status && <StatusBadge status={build.job_status} />}
                          {build.job_status !== "CANCELLED" && build.error_message && (
                            <span className="muted">{build.error_message}</span>
                          )}
                          {owner && build.status === "BUILDING" && (
                            <button className="btn btn-sm" disabled={busy}
                              onClick={() => void cancel(build.job_id!)}>
                              {t("common.cancel")}
                            </button>
                          )}
                        </div>
                      ) : "—"}
                    </td>
                    <td className="num">
                      {formatNumber(build.chunk_count, lang)}
                      {build.target_chunks != null && " / " + formatNumber(build.target_chunks, lang)}
                    </td>
                    <td className="muted">
                      {build.started_at ? formatDate(build.started_at, lang) : "—"}
                    </td>
                    <td>
                      {build.is_active ? (
                        <span className="chip chip-accent">{t("indexes.activeYes")}</span>
                      ) : (
                        <span className="faint">—</span>
                      )}
                    </td>
                    <td className="num">
                      {owner && <button
                        className="btn btn-sm"
                        disabled={busy || !!error || !eligible(build) || build.status !== "READY" || build.is_active}
                        onClick={() => void activate(build)}
                      >
                        {t("indexes.activate")}
                      </button>}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </AppShell>
  );
}
