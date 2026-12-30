//! SeaORM migrations for the SQL store schema.
//!
//! Every schema change (table creation, column additions, legacy table
//! upgrades) belongs in a new migration here; `SqlInner::open` applies pending
//! migrations through `Migrator::up` before any query runs.

use super::schema;
use sea_orm::{DbBackend, Statement};
use sea_orm_migration::prelude::*;

pub(crate) struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261230_000001_create_flow_schema::Migration)]
    }
}

mod m20261230_000001_create_flow_schema {
    use super::*;

    pub struct Migration;

    impl MigrationName for Migration {
        fn name(&self) -> &str {
            "m20261230_000001_create_flow_schema"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let backend = manager.get_database_backend();

            if !manager.has_table(schema::DOCUMENTS_TABLE).await? {
                let mut create = Table::create();
                create
                    .table(Alias::new(schema::DOCUMENTS_TABLE))
                    .if_not_exists()
                    .col(
                        ColumnDef::new(Alias::new("key"))
                            .text()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Alias::new("value")).blob().not_null());
                manager.create_table(create.to_owned()).await?;
                if backend == DbBackend::Postgres {
                    set_text_collation(manager, schema::DOCUMENTS_TABLE, &["key"]).await?;
                }
            }

            if !manager.has_table(schema::COLLECTIONS_TABLE).await? {
                let mut create = Table::create();
                create
                    .table(Alias::new(schema::COLLECTIONS_TABLE))
                    .if_not_exists()
                    .col(ColumnDef::new(Alias::new("collection")).text().not_null())
                    .col(ColumnDef::new(Alias::new("id")).text().not_null())
                    .col(ColumnDef::new(Alias::new("value")).text().not_null())
                    .primary_key(
                        Index::create()
                            .col(Alias::new("collection"))
                            .col(Alias::new("id")),
                    );
                manager.create_table(create.to_owned()).await?;
                if backend == DbBackend::Postgres {
                    set_text_collation(manager, schema::COLLECTIONS_TABLE, &["collection", "id"])
                        .await?;
                }
            }

            for table in schema::DATA_TABLES {
                if !manager.has_table(table.table).await? {
                    let mut create = Table::create();
                    create.table(Alias::new(table.table)).if_not_exists().col(
                        ColumnDef::new(Alias::new("id"))
                            .text()
                            .not_null()
                            .primary_key(),
                    );
                    for column in table.columns {
                        let mut def = ColumnDef::new(Alias::new(column.name));
                        match column.kind {
                            schema::ColumnKind::Text | schema::ColumnKind::Json => {
                                def.text();
                            }
                            schema::ColumnKind::Integer => {
                                def.big_integer();
                            }
                            schema::ColumnKind::Bool => {
                                def.boolean();
                            }
                        }
                        def.null();
                        create.col(def);
                    }
                    create.col(ColumnDef::new(Alias::new("value")).text().not_null());
                    manager.create_table(create.to_owned()).await?;

                    if backend == DbBackend::Postgres {
                        let mut text_columns = vec!["id"];
                        text_columns.extend(table.columns.iter().filter_map(|column| {
                            matches!(
                                column.kind,
                                schema::ColumnKind::Text | schema::ColumnKind::Json
                            )
                            .then_some(column.name)
                        }));
                        set_text_collation(manager, table.table, &text_columns).await?;
                    }

                    for field in table.indexes {
                        let name = format!("idx_{}_{}", table.table, field);
                        manager
                            .create_index(
                                Index::create()
                                    .if_not_exists()
                                    .name(name)
                                    .table(Alias::new(table.table))
                                    .col(Alias::new(*field))
                                    .to_owned(),
                            )
                            .await?;
                    }
                }
            }

            Ok(())
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for table in schema::DATA_TABLES.iter().rev() {
                manager
                    .drop_table(
                        Table::drop()
                            .table(Alias::new(table.table))
                            .if_exists()
                            .to_owned(),
                    )
                    .await?;
            }
            for table in [schema::COLLECTIONS_TABLE, schema::DOCUMENTS_TABLE] {
                manager
                    .drop_table(
                        Table::drop()
                            .table(Alias::new(table))
                            .if_exists()
                            .to_owned(),
                    )
                    .await?;
            }
            Ok(())
        }

        fn use_transaction(&self) -> Option<bool> {
            Some(true)
        }
    }
}

async fn set_text_collation(
    manager: &SchemaManager<'_>,
    table: &str,
    columns: &[&str],
) -> Result<(), DbErr> {
    let conn = manager.get_connection();
    for column in columns {
        let sql =
            format!("ALTER TABLE \"{table}\" ALTER COLUMN \"{column}\" TYPE TEXT COLLATE \"C\"");
        conn.execute_raw(Statement::from_string(DbBackend::Postgres, sql))
            .await?;
    }
    Ok(())
}
