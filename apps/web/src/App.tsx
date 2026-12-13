import { lazy, Suspense, useEffect, useState } from "react";
import { Navigate, Route, Routes, useLocation, useParams } from "react-router-dom";
import { useT } from "./i18n";
import { ApiError, me as fetchMe } from "./lib/api";
import type { Me } from "./lib/types";
import { ErrorNotice } from "./components/ui";
import { LoginPage, useReturnTo } from "./pages/LoginPage";
import { ProjectsPage } from "./pages/ProjectsPage";
const DocumentsPage = lazy(() => import("./pages/DocumentsPage").then((module) => ({ default: module.DocumentsPage })));
const DocumentPage = lazy(() => import("./pages/DocumentPage").then((module) => ({ default: module.DocumentPage })));
const SearchPage = lazy(() => import("./pages/SearchPage").then((module) => ({ default: module.SearchPage })));
const ChunkExplorerPage = lazy(() => import("./pages/ChunkExplorerPage").then((module) => ({ default: module.ChunkExplorerPage })));
const IndexesPage = lazy(() => import("./pages/IndexesPage").then((module) => ({ default: module.IndexesPage })));
const GraphPage = lazy(() => import("./pages/GraphPage").then((module) => ({ default: module.GraphPage })));
const OntologyPage = lazy(() => import("./pages/OntologyPage").then((module) => ({ default: module.OntologyPage })));
const SecurityPage = lazy(() => import("./pages/SecurityPage").then((module) => ({ default: module.SecurityPage })));
const UsersPage = lazy(() => import("./pages/UsersPage").then((module) => ({ default: module.UsersPage })));

function SignIn() {
  const { pathname, search } = useLocation();
  const params = new URLSearchParams(search);
  params.delete("quote");
  const target = pathname + (params.size ? "?" + params : "");
  return <Navigate to="/login" replace state={{ returnTo: target }} />;
}

export default function App() {
  const returnTo = useReturnTo();
  const [me, setMe] = useState<Me | null>(null);
  const [loading, setLoading] = useState(true);
  const { t } = useT();

  const [error, setError] = useState<unknown>(null);
  function refresh() {
    setError(null);
    fetchMe()
      .then(setMe)
      .catch((cause) => {
        if (cause instanceof ApiError && cause.status === 401) setMe(null);
        else setError(cause);
      })
      .finally(() => setLoading(false));
  }
  useEffect(refresh, []);

  if (error) return <main className="auth-screen"><ErrorNotice error={error} onRetry={() => {
    setLoading(true);
    refresh();
  }} /></main>;

  if (loading) {
    return (
      <div className="auth-screen">
        <div className="panel panel-body stack splash-panel">
          <div className="skeleton skeleton-60" />
          <div className="skeleton skeleton-90" />
          <span className="faint">{t("common.loading")}</span>
        </div>
      </div>
    );
  }

  const onLoggedOut = () => {
    setMe(null);
  };
  const signInDestination = returnTo === "/" && me?.memberships.length === 1
    ? `/projects/${me.memberships[0].project_id}/documents`
    : returnTo;

  return (
    <Suspense fallback={<main role="status" className="page">{t("common.loading")}</main>}>
    <Routes>
      <Route
        path="/login"
        element={me ? <Navigate to={signInDestination} replace /> : <LoginPage onLogin={setMe} />}
      />
      <Route
        path="/"
        element={
          me ? <ProjectsPage me={me} onLoggedOut={onLoggedOut} /> : <SignIn />
        }
      />
      <Route
        path="/security"
        element={
          me ? <SecurityPage me={me} onLoggedOut={onLoggedOut} /> : <SignIn />
        }
      />
      <Route
        path="/users"
        element={
          me ? <UsersPage {...{ onMembershipChange: refresh }} me={me} onLoggedOut={onLoggedOut} /> : <SignIn />
        }
      />
      <Route path="/projects/:pid/documents" element={<DocumentsRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route
        path="/projects/:pid/documents/:did"
        element={<DocumentRoute me={me} onLoggedOut={onLoggedOut} />}
      />
      <Route
        path="/projects/:pid/documents/:did/explorer"
        element={<ExplorerRoute me={me} onLoggedOut={onLoggedOut} />}
      />
      <Route path="/projects/:pid/indexes" element={<IndexesRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="/projects/:pid/graph" element={<GraphRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="/projects/:pid/ontology" element={<OntologyRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="/projects/:pid/search" element={<SearchRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
    </Suspense>
  );
}

function DocumentsRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <DocumentsPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function DocumentRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "", did = "" } = useParams();
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <DocumentPage key={pid + ":" + did} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function ExplorerRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  const { pathname, search } = useLocation();
  const explorerKey = pathname + search;
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <ChunkExplorerPage key={pid + ":" + explorerKey} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function IndexesRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <IndexesPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function GraphRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <GraphPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function OntologyRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <OntologyPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function SearchRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <SignIn />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <SearchPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}
