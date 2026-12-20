use las_domain::ai::{Budget, Usage};
use las_storage::{ai::LedgerError, SqliteRoomRepository};
use uuid::Uuid;

#[tokio::test]
async fn budget_reservations_serialize_and_survive_restart() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("ledger.sqlite");
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    let id = Uuid::new_v4();
    let budget = Budget {
        limit: 1000,
        input_rate: 1_000_000,
        output_rate: 1_000_000,
        input_ceiling: 600,
    };
    let request_a = Uuid::new_v4();
    let request_b = Uuid::new_v4();
    let reserve = budget.reserve(50);
    let (left, right) = tokio::join!(
        store.reserve_local_ai(id, request_a, Some(budget), reserve),
        store.reserve_local_ai(id, request_b, Some(budget), reserve)
    );
    let confirmed = match (left, right) {
        (Ok(()), Err(LedgerError::BudgetExceeded)) => request_a,
        (Err(LedgerError::BudgetExceeded), Ok(())) => request_b,
        other => panic!("exactly one request must fit: {other:?}"),
    };
    drop(store);
    let store = SqliteRoomRepository::open(&path).await.unwrap();
    assert_eq!(store.local_ai_meter(id).await.unwrap().held, 650);
    let usage = Usage {
        prompt_tokens: Some(40),
        completion_tokens: Some(25),
        total_tokens: None,
    };
    store
        .settle_local_ai(confirmed, Some(budget), &usage)
        .await
        .unwrap();
    let meter = store.local_ai_meter(id).await.unwrap();
    assert_eq!(
        (
            meter.held,
            meter.exact_estimates,
            meter.requests,
            meter.prompt_tokens
        ),
        (0, 65, 1, 40)
    );

    let next = Uuid::new_v4();
    store
        .reserve_local_ai(id, next, Some(budget), reserve)
        .await
        .unwrap();
    store
        .settle_local_ai(
            next,
            Some(budget),
            &Usage {
                prompt_tokens: Some(3),
                completion_tokens: None,
                total_tokens: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(store.local_ai_meter(id).await.unwrap().held, reserve);
    assert!(store
        .reserve_local_ai(id, next, Some(budget), 1)
        .await
        .is_err());
}
