use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("notes", |table| {
            table.ulid("id").primary();
            table.string("title");
            table.big_integer("rank");
        })
        .await
}
