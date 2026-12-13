use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Fumishiru API",
        version = "0.1.0",
        description = "Fumishiru knowledge management, document import, retrieval, evidence and ontology APIs."
    ),
    paths(
        crate::routes::auth::login,
        crate::routes::auth::logout,
        crate::routes::auth::me,
        crate::routes::auth::auth_config,
        crate::routes::auth::oidc_start,
        crate::routes::auth::oidc_callback,
        crate::routes::auth::oidc_backchannel_logout,
        crate::routes::auth::oidc_frontchannel_logout,
        crate::routes::auth::oidc_frontchannel_logout_post,
        crate::routes::auth::list_sessions,
        crate::routes::auth::revoke_session,
        crate::routes::auth::logout_all,
        crate::routes::project::project_me,
        crate::routes::project::list_members,
        crate::routes::project::update_member_role,
        crate::routes::document::create_upload_url,
        crate::routes::document::register,
        crate::routes::document::list_document_revisions,
        crate::routes::document::register_revision,
        crate::routes::document::revision_content,
        crate::routes::document::activate_revision,
        crate::routes::document::bulk_import,
        crate::routes::document::rebind_import_source,
        crate::routes::document::browser_import,
        crate::routes::document::list,
        crate::routes::document::detail,
        crate::routes::document::content,
        crate::routes::document::tree,
        crate::routes::document::chunks,
        crate::routes::document::delete_document,
        crate::routes::document::parse,
        crate::routes::document::audit_logs,
        crate::routes::index_build::list_index_builds,
        crate::routes::index_build::create_index_build,
        crate::routes::index_build::activate_index_build,
        crate::routes::graph::ontology,
        crate::routes::graph::publish_ontology,
        crate::routes::graph::create_ontology_draft,
        crate::routes::graph::ontology_draft,
        crate::routes::graph::ontology_versions,
        crate::routes::graph::discard_ontology_draft,
        crate::routes::graph::upsert_entity_type,
        crate::routes::graph::delete_entity_type,
        crate::routes::graph::upsert_relation_type,
        crate::routes::graph::delete_relation_type,
        crate::routes::graph::entities,
        crate::routes::graph::neighbors,
        crate::routes::graph::subgraph,
        crate::routes::graph::path,
        crate::routes::graph::traceability,
        crate::routes::graph::stats,
        crate::routes::graph::rebuild,
        crate::routes::graph::rebuild_job,
        crate::routes::graph::rebuild_abort,
        crate::routes::knowledge::search,
        crate::routes::retrieval::retrieval_query,
        crate::routes::retrieval::list_runs,
        crate::routes::knowledge::retokenize,
        crate::routes::knowledge::embedding_models,
        crate::routes::knowledge::chunk,
        crate::routes::knowledge::evidence,
        crate::routes::job::job,
        crate::routes::job::cancel,
        crate::routes::job::retry,
        crate::routes::job::history,
        crate::routes::job::lines,
        crate::routes::job::events,
        crate::routes::upload::receive
    ),
    components(schemas(contracts::Problem, contracts::FieldError))
)]
pub struct ApiDoc;

/// An uninterpreted file, not an array of JSON integers.
pub struct Binary;
impl utoipa::PartialSchema for Binary {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}
impl utoipa::ToSchema for Binary {}
