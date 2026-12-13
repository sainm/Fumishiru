//! PostgreSQL を正本とするナレッジグラフの Neo4j 投影。

#![forbid(unsafe_code)]

pub mod neo4j;

pub use neo4j::{EntityProjection, GraphError, Neo4jProjector, RelationshipProjection};
