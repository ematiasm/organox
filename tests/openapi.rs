//! OpenAPI contract tests for supplier accounts, suppliers, purchases, and
//! wallet movement kinds.

use serde_json::{Value, json};

fn spec_json() -> Value {
    serde_json::to_value(organox::openapi::spec()).expect("OpenAPI spec must serialize")
}

#[test]
fn supplier_accounts_paths_and_tag_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    for (path, methods) in [
        ("/api/v1/suppliers/{id}/account", &["get"][..]),
        ("/api/v1/suppliers/{id}/payments", &["get", "post"][..]),
        ("/api/v1/suppliers/{id}/credit-refunds", &["post"][..]),
        ("/api/v1/accounts/payables", &["get"][..]),
        ("/api/v1/purchases/{id}/returns", &["get", "post"][..]),
    ] {
        let entry = paths
            .get(path)
            .unwrap_or_else(|| panic!("missing documented path {path}"));
        for method in methods {
            assert!(
                entry.get(*method).is_some(),
                "missing documented method {method} on {path}"
            );
        }
    }

    let tags = doc["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|t| t["name"] == "supplier_accounts"),
        "missing supplier_accounts tag"
    );
    assert!(
        tags.iter().any(|t| t["name"] == "purchase_returns"),
        "missing purchase_returns tag"
    );
}

#[test]
fn supplier_accounts_suppliers_purchases_and_wallet_schemas_are_complete() {
    let doc = spec_json();
    let schemas = &doc["components"]["schemas"];

    // SupplierResponse includes credit_limit, balance, available_credit as strings.
    for field in ["credit_limit", "balance", "available_credit"] {
        let raw = serde_json::to_string(&schemas["SupplierResponse"]["properties"][field])
            .unwrap_or_else(|_| panic!("SupplierResponse.{field} missing"));
        assert!(
            raw.contains("\"string\""),
            "SupplierResponse.{field}: {raw}"
        );
        assert!(
            !raw.contains("\"number\""),
            "SupplierResponse.{field}: {raw}"
        );
    }

    // Purchases on_account and credit_applied are documented as strings.
    for (schema_name, prop_name) in [
        ("CompletePurchaseRequest", "on_account"),
        ("CompletedPurchaseResponse", "credit_applied"),
    ] {
        let raw = serde_json::to_string(&schemas[schema_name]["properties"][prop_name])
            .unwrap_or_else(|_| panic!("{schema_name}.{prop_name} missing"));
        assert!(
            raw.contains("\"string\""),
            "{schema_name}.{prop_name}: {raw}"
        );
    }

    // WalletMovementKind includes the two new supplier account kinds.
    let kinds = schemas["WalletMovementKind"]["enum"]
        .as_array()
        .expect("WalletMovementKind enum");
    assert!(
        kinds.iter().any(|v| v == "purchase_refund"),
        "missing purchase_refund in WalletMovementKind"
    );
    assert!(
        kinds.iter().any(|v| v == "supplier_account_payment"),
        "missing supplier_account_payment in WalletMovementKind"
    );
    assert!(
        kinds.iter().any(|v| v == "supplier_account_refund"),
        "missing supplier_account_refund in WalletMovementKind"
    );
    assert!(
        kinds.iter().any(|v| v == "payroll_payment"),
        "missing payroll_payment in WalletMovementKind"
    );

    // All supplier account DTO decimal fields are documented as strings.
    const DECIMAL_FIELDS: &[(&str, &[&str])] = &[
        (
            "SupplierAccountResponse",
            &["balance", "available_credit", "outstanding_total"],
        ),
        (
            "SupplierAccountStatementEntryResponse",
            &["amount", "running_balance"],
        ),
        (
            "OutstandingPurchaseResponse",
            &["charged", "cancelled", "allocated", "outstanding"],
        ),
        ("RecordSupplierPaymentRequest", &["amount"]),
        ("SupplierPaymentAllocationRequest", &["amount"]),
        ("SupplierPaymentResponse", &["balance", "available_credit"]),
        ("SupplierPaymentAllocationResponse", &["outstanding"]),
        ("SupplierPaymentLogResponse", &["amount", "allocated_total"]),
        ("SupplierPaymentLogAllocationResponse", &["amount"]),
        ("RefundSupplierCreditRequest", &["amount"]),
        (
            "SupplierCreditRefundResponse",
            &["balance", "available_credit"],
        ),
        (
            "PayablesAgingBucketsResponse",
            &["days_0_30", "days_31_60", "days_61_90", "days_90_plus"],
        ),
        (
            "PayableSupplierResponse",
            &["balance", "available_credit", "outstanding_total"],
        ),
        (
            "PayablesResponse",
            &[
                "total_balance",
                "total_available_credit",
                "total_outstanding",
            ],
        ),
    ];

    for (schema_name, fields) in DECIMAL_FIELDS {
        for field in *fields {
            let prop = &schemas[schema_name]["properties"][field];
            assert!(
                !prop.is_null(),
                "{schema_name}.{field} missing from OpenAPI schemas"
            );
            let raw = serde_json::to_string(prop).unwrap();
            assert!(
                raw.contains("\"string\"")
                    && !raw.contains("\"number\"")
                    && !raw.contains("\"object\""),
                "{schema_name}.{field} must be string, was: {raw}"
            );
        }
    }
}

/// Every documented parameter must sit where the route actually reads it: a
/// `limit`/`offset`/`search` filter is a query parameter, and a parameter
/// declared `in: path` must be one of the `{placeholders}` in the route.
///
/// The spec is what clients generate their call signatures from, so a filter
/// published as a path parameter is a broken client, not a cosmetic slip.
#[test]
fn parameters_are_declared_in_the_location_the_route_uses() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    for (path, operations) in paths {
        for (method, operation) in operations.as_object().expect("operations object") {
            for parameter in operation
                .get("parameters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let name = parameter["name"].as_str().expect("parameter name");
                let location = parameter["in"].as_str().expect("parameter location");

                if location == "path" {
                    assert!(
                        path.contains(&format!("{{{name}}}")),
                        "{method} {path} declares {name} in the path, but the route has no such placeholder"
                    );
                } else {
                    assert_eq!(
                        location, "query",
                        "{method} {path} declares {name} in an unexpected location"
                    );
                }
            }
        }
    }
}

#[test]
fn settings_paths_tag_and_setup_fields_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    let settings_path = paths
        .get("/api/v1/settings")
        .expect("missing /api/v1/settings path");
    assert!(
        settings_path.get("get").is_some(),
        "missing GET /api/v1/settings"
    );
    assert!(
        settings_path.get("patch").is_some(),
        "missing PATCH /api/v1/settings"
    );

    let tags = doc["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|t| t["name"] == "settings"),
        "missing settings tag"
    );

    let schemas = &doc["components"]["schemas"];
    for name in [
        "AppLocale",
        "AppTimeFormat",
        "OrderSupplierFallback",
        "SettingsResponse",
        "UpdateSettingsRequest",
    ] {
        assert!(!schemas[name].is_null(), "missing OpenAPI schema {name}");
    }

    // The hour format reaches both the read contract and the partial update.
    assert!(
        !schemas["SettingsResponse"]["properties"]["time_format"].is_null(),
        "SettingsResponse.time_format missing from OpenAPI schemas"
    );
    assert!(
        !schemas["UpdateSettingsRequest"]["properties"]["time_format"].is_null(),
        "UpdateSettingsRequest.time_format missing from OpenAPI schemas"
    );
    // Its values are an enum, not free text, so the client cannot send anything else.
    assert_eq!(
        schemas["AppTimeFormat"]["enum"],
        json!(["auto", "h12", "h23"]),
        "AppTimeFormat enum must list every accepted value"
    );

    // The purchase-order supplier fallback reaches the read contract and the
    // partial update, with its own enum schema.
    assert!(
        !schemas["SettingsResponse"]["properties"]["order_supplier_fallback"].is_null(),
        "SettingsResponse.order_supplier_fallback missing from OpenAPI schemas"
    );
    assert!(
        !schemas["UpdateSettingsRequest"]["properties"]["order_supplier_fallback"].is_null(),
        "UpdateSettingsRequest.order_supplier_fallback missing from OpenAPI schemas"
    );
    assert_eq!(
        schemas["OrderSupplierFallback"]["enum"],
        json!(["last_supplier", "lowest_cost", "manual"]),
        "OrderSupplierFallback enum must list every accepted value"
    );

    let setup_props = &schemas["SetupRequest"]["properties"];
    assert!(
        !setup_props["timezone"].is_null(),
        "SetupRequest.timezone missing"
    );
    assert!(
        !setup_props["locale"].is_null(),
        "SetupRequest.locale missing"
    );
}

#[test]
fn business_profile_path_tag_and_setup_fields_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    let profile_path = paths
        .get("/api/v1/business-profile")
        .expect("missing /api/v1/business-profile path");
    assert!(
        profile_path.get("get").is_some(),
        "missing GET /api/v1/business-profile"
    );
    assert!(
        profile_path.get("patch").is_some(),
        "missing PATCH /api/v1/business-profile"
    );

    let tags = doc["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|t| t["name"] == "business_profile"),
        "missing business_profile tag"
    );

    let schemas = &doc["components"]["schemas"];
    for name in ["BusinessProfileResponse", "UpdateBusinessProfileRequest"] {
        assert!(!schemas[name].is_null(), "missing OpenAPI schema {name}");
    }

    // The bank fields are part of both the read contract and the update.
    for field in [
        "bank_name",
        "bank_account",
        "bank_account_holder",
        "bank_note",
    ] {
        assert!(
            !schemas["BusinessProfileResponse"]["properties"][field].is_null(),
            "BusinessProfileResponse.{field} missing from OpenAPI schemas"
        );
        assert!(
            !schemas["UpdateBusinessProfileRequest"]["properties"][field].is_null(),
            "UpdateBusinessProfileRequest.{field} missing from OpenAPI schemas"
        );
    }

    // The configurable document footer reaches both the read contract and the
    // partial update.
    assert!(
        !schemas["BusinessProfileResponse"]["properties"]["document_footer"].is_null(),
        "BusinessProfileResponse.document_footer missing from OpenAPI schemas"
    );
    assert!(
        !schemas["UpdateBusinessProfileRequest"]["properties"]["document_footer"].is_null(),
        "UpdateBusinessProfileRequest.document_footer missing from OpenAPI schemas"
    );

    // The setup contract carries the optional business fields, with the
    // contact email under its own name (SetupRequest.email is the owner user).
    let setup_props = &schemas["SetupRequest"]["properties"];
    for field in [
        "trade_name",
        "legal_name",
        "address",
        "phone",
        "business_email",
        "tax_id",
        "document_footer",
        "bank_name",
        "bank_account",
        "bank_account_holder",
        "bank_note",
    ] {
        assert!(
            !setup_props[field].is_null(),
            "SetupRequest.{field} missing"
        );
    }
}

#[test]
fn party_payment_term_days_fields_are_documented() {
    let doc = spec_json();
    let schemas = &doc["components"]["schemas"];

    for schema_name in [
        "CustomerResponse",
        "CreateCustomerRequest",
        "UpdateCustomerRequest",
        "SupplierResponse",
        "CreateSupplierRequest",
        "UpdateSupplierRequest",
    ] {
        let prop = &schemas[schema_name]["properties"]["payment_term_days"];
        assert!(
            !prop.is_null(),
            "{schema_name}.payment_term_days missing from OpenAPI schemas"
        );
        let raw = serde_json::to_string(prop).unwrap();
        assert!(
            raw.contains("\"integer\""),
            "{schema_name}.payment_term_days must be documented as integer, was: {raw}"
        );
    }
}

#[test]
fn due_date_endpoints_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    for path in [
        "/api/v1/purchases/{id}/due-date",
        "/api/v1/sales/{id}/due-date",
    ] {
        let entry = paths
            .get(path)
            .unwrap_or_else(|| panic!("missing documented path {path}"));
        assert!(entry.get("put").is_some(), "missing PUT on {path}");
    }

    let schemas = &doc["components"]["schemas"];
    for schema_name in [
        "PurchaseResponse",
        "SetPurchaseDueDateRequest",
        "CompletePurchaseRequest",
        "SaleResponse",
        "SetSaleDueDateRequest",
        "CompleteSaleRequest",
        "OutstandingSaleResponse",
        "OutstandingPurchaseResponse",
    ] {
        let prop = &schemas[schema_name]["properties"]["due_date"];
        assert!(
            !prop.is_null(),
            "{schema_name}.due_date missing from OpenAPI schemas"
        );
    }
}

#[test]
fn user_identity_and_actor_ref_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    let user_id_path = paths
        .get("/api/v1/users/{id}")
        .expect("missing /api/v1/users/{id}");
    assert!(
        user_id_path.get("patch").is_some(),
        "missing PATCH /api/v1/users/{{id}}"
    );

    let schemas = &doc["components"]["schemas"];

    // ActorRef exposes ONLY `id` and `display_name` (never email/username/role).
    let actor_props = schemas["ActorRef"]["properties"]
        .as_object()
        .expect("ActorRef.properties");
    assert_eq!(
        actor_props.len(),
        2,
        "ActorRef must carry only id and display_name"
    );
    assert!(actor_props.contains_key("id"));
    assert!(actor_props.contains_key("display_name"));

    // Every operational document and ledger DTO exposes `operator` (`ActorRef`)
    // and never exposes raw `created_by` or `operator_email`.
    for schema_name in [
        "PurchaseResponse",
        "SaleResponse",
        "CreditNoteResponse",
        "PurchaseReturnResponse",
        "MovementResponse",
        "WalletMovementResponse",
        "OperationalPaymentListItemResponse",
        "OperationalPaymentDetailResponse",
        "AccountStatementEntryResponse",
        "ReceiptLogResponse",
        "SupplierAccountStatementEntryResponse",
        "SupplierPaymentLogResponse",
    ] {
        let props = schemas[schema_name]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{schema_name}.properties missing"));
        assert!(
            props.contains_key("operator"),
            "{schema_name} must expose operator"
        );
        assert!(
            !props.contains_key("operator_email"),
            "{schema_name} must not expose operator_email"
        );
        assert!(
            !props.contains_key("created_by"),
            "{schema_name} must not expose raw created_by"
        );
    }

    // UserResponse exposes username, display_name, email, role, is_active.
    let user_props = schemas["UserResponse"]["properties"]
        .as_object()
        .expect("UserResponse.properties");
    for field in [
        "id",
        "username",
        "display_name",
        "email",
        "role",
        "is_active",
    ] {
        assert!(
            user_props.contains_key(field),
            "UserResponse missing {field}"
        );
    }
}

#[test]
fn purchase_cost_updates_and_supplier_costs_paths_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    for (path, method) in [
        ("/api/v1/products/{id}/supplier-costs", "get"),
        (
            "/api/v1/products/{id}/supplier-costs/{supplier_id}",
            "patch",
        ),
        ("/api/v1/suppliers/{id}/product-costs", "get"),
        ("/api/v1/products/bulk-pricing", "post"),
    ] {
        let entry = paths
            .get(path)
            .unwrap_or_else(|| panic!("missing documented path {path}"));
        assert!(
            entry.get(method).is_some(),
            "missing documented method {method} on {path}"
        );
    }

    let schemas = &doc["components"]["schemas"];
    for (schema_name, fields) in [
        (
            "ProductSupplierCostResponse",
            &["current_cost", "previous_cost", "change_percent"][..],
        ),
        (
            "SupplierProductCostResponse",
            &["current_cost", "previous_cost", "change_percent"][..],
        ),
        (
            "PurchaseCostChangeResponse",
            &[
                "current_cost",
                "new_cost",
                "change_percent",
                "current_price",
                "suggested_price",
                "supplier_previous_cost",
            ][..],
        ),
        ("BulkPricingItemRequest", &["cost", "price"][..]),
    ] {
        for field in fields {
            let raw = serde_json::to_string(&schemas[schema_name]["properties"][*field])
                .unwrap_or_else(|_| panic!("{schema_name}.{field} missing"));
            assert!(
                raw.contains("\"string\""),
                "{schema_name}.{field} must be string: {raw}"
            );
            assert!(
                !raw.contains("\"number\""),
                "{schema_name}.{field} must not be number: {raw}"
            );
        }
    }

    for schema_name in ["ProductSupplierCostResponse", "SupplierProductCostResponse"] {
        let raw = serde_json::to_string(&schemas[schema_name]["properties"]["is_preferred"])
            .unwrap_or_else(|_| panic!("{schema_name}.is_preferred missing"));
        assert!(
            raw.contains("\"boolean\""),
            "{schema_name}.is_preferred must be boolean: {raw}"
        );
    }

    assert!(
        schemas["CompletedPurchaseResponse"]["properties"]
            .get("cost_changes")
            .is_some(),
        "CompletedPurchaseResponse.cost_changes missing"
    );
    assert!(
        schemas["PurchaseItemResponse"]["properties"]
            .get("catalog_cost")
            .is_some(),
        "PurchaseItemResponse.catalog_cost missing"
    );
}

#[test]
fn document_number_fields_are_exposed_in_openapi_schemas() {
    let spec = spec_json();
    let schemas = &spec["components"]["schemas"];

    for (schema_name, field_name, nullable) in [
        ("SaleResponse", "doc_number", true),
        ("CompletedSaleResponse", "doc_number", false),
        ("PurchaseResponse", "doc_number", true),
        ("CompletedPurchaseResponse", "doc_number", false),
        ("CreditNoteResponse", "doc_number", false),
        ("SaleCreditNotesResponse", "sale_doc_number", true),
        ("PurchaseReturnResponse", "doc_number", false),
        (
            "PurchaseReturnsSummaryResponse",
            "purchase_doc_number",
            true,
        ),
        ("AccountStatementEntryResponse", "doc_number", true),
        ("OutstandingSaleResponse", "doc_number", true),
        ("ReceiptLogAllocationResponse", "sale_doc_number", true),
        ("SupplierAccountStatementEntryResponse", "doc_number", true),
        ("OutstandingPurchaseResponse", "doc_number", true),
        (
            "SupplierPaymentLogAllocationResponse",
            "purchase_doc_number",
            true,
        ),
    ] {
        let prop = schemas[schema_name]["properties"]
            .get(field_name)
            .unwrap_or_else(|| panic!("{schema_name}.{field_name} missing"));
        let raw = serde_json::to_string(prop).unwrap();
        assert!(
            raw.contains("\"integer\""),
            "{schema_name}.{field_name} must be integer: {raw}"
        );
        assert_eq!(
            raw.contains("\"null\""),
            nullable,
            "{schema_name}.{field_name} nullability mismatch: {raw}"
        );
    }
}

#[test]
fn operational_payments_sales_schemas_are_documented() {
    let spec = spec_json();
    let schemas = &spec["components"]["schemas"];

    for field in ["reference_number", "note"] {
        assert!(
            schemas["SalePaymentRequest"]["properties"]
                .get(field)
                .is_some(),
            "SalePaymentRequest.{field} missing"
        );
    }

    for field in [
        "payment_method_id",
        "payment_method_name",
        "wallet_id",
        "wallet_name",
        "amount",
        "reference_number",
        "note",
    ] {
        assert!(
            schemas["SalePaymentResponse"]["properties"]
                .get(field)
                .is_some(),
            "SalePaymentResponse.{field} missing"
        );
    }
    let amount_raw = serde_json::to_string(&schemas["SalePaymentResponse"]["properties"]["amount"])
        .expect("amount schema");
    assert!(
        amount_raw.contains("\"string\"") && !amount_raw.contains("\"number\""),
        "SalePaymentResponse.amount must be string: {amount_raw}"
    );

    for schema_name in ["SaleResponse", "CompletedSaleResponse"] {
        assert!(
            schemas[schema_name]["properties"]
                .get("payment_id")
                .is_some(),
            "{schema_name}.payment_id missing"
        );
        let doc_prop = schemas[schema_name]["properties"]
            .get("payment_doc_number")
            .unwrap_or_else(|| panic!("{schema_name}.payment_doc_number missing"));
        let raw = serde_json::to_string(doc_prop).unwrap();
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.payment_doc_number must be nullable integer: {raw}"
        );
    }

    let paths = spec["paths"].as_object().expect("paths object");
    assert!(
        paths["/api/v1/sales/{id}/complete"]["post"]["responses"]
            .get("400")
            .is_some(),
        "POST /api/v1/sales/{{id}}/complete must document 400 response"
    );
}

#[test]
fn operational_payments_purchases_schemas_are_documented() {
    let spec = spec_json();
    let schemas = &spec["components"]["schemas"];

    for field in ["reference_number", "note"] {
        assert!(
            schemas["PurchasePaymentRequest"]["properties"]
                .get(field)
                .is_some(),
            "PurchasePaymentRequest.{field} missing"
        );
    }

    for field in [
        "payment_method_id",
        "payment_method_name",
        "wallet_id",
        "wallet_name",
        "amount",
        "reference_number",
        "note",
    ] {
        assert!(
            schemas["PurchasePaymentResponse"]["properties"]
                .get(field)
                .is_some(),
            "PurchasePaymentResponse.{field} missing"
        );
    }
    let amount_raw =
        serde_json::to_string(&schemas["PurchasePaymentResponse"]["properties"]["amount"])
            .expect("amount schema");
    assert!(
        amount_raw.contains("\"string\"") && !amount_raw.contains("\"number\""),
        "PurchasePaymentResponse.amount must be string: {amount_raw}"
    );

    for schema_name in ["PurchaseResponse", "CompletedPurchaseResponse"] {
        assert!(
            schemas[schema_name]["properties"]
                .get("payment_id")
                .is_some(),
            "{schema_name}.payment_id missing"
        );
        let doc_prop = schemas[schema_name]["properties"]
            .get("payment_doc_number")
            .unwrap_or_else(|| panic!("{schema_name}.payment_doc_number missing"));
        let raw = serde_json::to_string(doc_prop).unwrap();
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.payment_doc_number must be nullable integer: {raw}"
        );
    }

    assert!(
        schemas["PurchaseResponse"]["properties"]
            .get("payments")
            .is_some(),
        "PurchaseResponse.payments missing"
    );
    let purchase_on_account =
        serde_json::to_string(&schemas["PurchaseResponse"]["properties"]["on_account"])
            .expect("PurchaseResponse.on_account missing");
    assert!(
        purchase_on_account.contains("\"string\"") && !purchase_on_account.contains("\"number\""),
        "PurchaseResponse.on_account must be string"
    );

    let paths = spec["paths"].as_object().expect("paths object");
    assert!(
        paths["/api/v1/purchases/{id}/complete"]["post"]["responses"]
            .get("400")
            .is_some(),
        "POST /api/v1/purchases/{{id}}/complete must document 400 response"
    );
}

#[test]
fn operational_payments_customer_accounts_schemas_are_documented() {
    let spec = spec_json();
    let schemas = &spec["components"]["schemas"];

    for schema_name in ["CollectReceiptRequest", "RefundCreditRequest"] {
        assert!(
            schemas[schema_name]["properties"]
                .get("reference_number")
                .is_some(),
            "{schema_name}.reference_number missing"
        );
    }

    for schema_name in [
        "ReceiptResponse",
        "CreditRefundResponse",
        "ReceiptLogResponse",
    ] {
        for field in ["operational_payment_id", "reference_number"] {
            assert!(
                schemas[schema_name]["properties"].get(field).is_some(),
                "{schema_name}.{field} missing"
            );
        }
        let doc_prop = schemas[schema_name]["properties"]
            .get("doc_number")
            .unwrap_or_else(|| panic!("{schema_name}.doc_number missing"));
        let raw = serde_json::to_string(doc_prop).unwrap();
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.doc_number must be nullable integer: {raw}"
        );
    }

    for field in ["doc_number", "operational_payment_id", "reference_number"] {
        assert!(
            schemas["AccountStatementEntryResponse"]["properties"]
                .get(field)
                .is_some(),
            "AccountStatementEntryResponse.{field} missing"
        );
    }

    let paths = spec["paths"].as_object().expect("paths object");
    for path in [
        "/api/v1/customers/{id}/receipts",
        "/api/v1/customers/{id}/credit-refunds",
    ] {
        assert!(
            paths[path]["post"]["responses"].get("400").is_some(),
            "POST {path} must document 400 response"
        );
    }
}

#[test]
fn operational_payments_supplier_accounts_schemas_are_documented() {
    let spec = spec_json();
    let schemas = &spec["components"]["schemas"];

    for schema_name in [
        "RecordSupplierPaymentRequest",
        "RefundSupplierCreditRequest",
    ] {
        assert!(
            schemas[schema_name]["properties"]
                .get("reference_number")
                .is_some(),
            "{schema_name}.reference_number missing"
        );
    }

    for schema_name in [
        "SupplierPaymentResponse",
        "SupplierCreditRefundResponse",
        "SupplierPaymentLogResponse",
    ] {
        for field in ["operational_payment_id", "reference_number"] {
            assert!(
                schemas[schema_name]["properties"].get(field).is_some(),
                "{schema_name}.{field} missing"
            );
        }
        let doc_prop = schemas[schema_name]["properties"]
            .get("doc_number")
            .unwrap_or_else(|| panic!("{schema_name}.doc_number missing"));
        let raw = serde_json::to_string(doc_prop).unwrap();
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.doc_number must be nullable integer: {raw}"
        );
    }

    for field in ["doc_number", "operational_payment_id", "reference_number"] {
        assert!(
            schemas["SupplierAccountStatementEntryResponse"]["properties"]
                .get(field)
                .is_some(),
            "SupplierAccountStatementEntryResponse.{field} missing"
        );
    }

    let paths = spec["paths"].as_object().expect("paths object");
    for path in [
        "/api/v1/suppliers/{id}/payments",
        "/api/v1/suppliers/{id}/credit-refunds",
    ] {
        assert!(
            paths[path]["post"]["responses"].get("400").is_some(),
            "POST {path} must document 400 response"
        );
    }
}

#[test]
fn operational_payments_returns_schemas_are_documented() {
    let spec = spec_json();
    let schemas = &spec["components"]["schemas"];

    for schema_name in ["CreditNoteResponse", "PurchaseReturnResponse"] {
        let payment_id = schemas[schema_name]["properties"]
            .get("payment_id")
            .unwrap_or_else(|| panic!("{schema_name}.payment_id missing"));
        let payment_id_raw = serde_json::to_string(payment_id).unwrap();
        assert!(
            payment_id_raw.contains("\"string\"") && payment_id_raw.contains("\"null\""),
            "{schema_name}.payment_id must be nullable string: {payment_id_raw}"
        );

        let doc_prop = schemas[schema_name]["properties"]
            .get("payment_doc_number")
            .unwrap_or_else(|| panic!("{schema_name}.payment_doc_number missing"));
        let raw = serde_json::to_string(doc_prop).unwrap();
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.payment_doc_number must be nullable integer: {raw}"
        );
    }
}

#[test]
fn operational_payments_read_api_and_wallet_movements_are_documented() {
    let spec = spec_json();
    let paths = spec["paths"].as_object().expect("paths object");

    for path in ["/api/v1/payments", "/api/v1/payments/{id}"] {
        let entry = paths
            .get(path)
            .unwrap_or_else(|| panic!("missing documented path {path}"));
        assert!(entry.get("get").is_some(), "missing GET on {path}");
    }

    let schemas = &spec["components"]["schemas"];

    assert_eq!(
        schemas["PaymentDirection"]["enum"],
        json!(["inflow", "outflow"])
    );
    assert_eq!(
        schemas["OperationalPaymentKind"]["enum"],
        json!([
            "sale_payment",
            "purchase_payment",
            "customer_receipt",
            "supplier_payment",
            "credit_note_refund",
            "purchase_return_refund",
            "customer_credit_refund",
            "supplier_credit_refund",
            "expense_payment",
            "employee_payment"
        ])
    );

    for (schema_name, field) in [
        ("OperationalPaymentListItemResponse", "total"),
        ("OperationalPaymentDetailResponse", "total"),
        ("OperationalPaymentTenderResponse", "amount"),
    ] {
        let raw = serde_json::to_string(&schemas[schema_name]["properties"][field])
            .unwrap_or_else(|_| panic!("{schema_name}.{field} missing"));
        assert!(
            raw.contains("\"string\"")
                && !raw.contains("\"number\"")
                && !raw.contains("\"object\""),
            "{schema_name}.{field} must be string: {raw}"
        );
    }

    for field in [
        "id",
        "doc_number",
        "kind",
        "direction",
        "total",
        "expense_id",
        "expense_doc_number",
        "payroll_profile_id",
        "employee_name",
        "payroll_settlement_id",
        "payroll_settlement_doc_number",
        "tenders_count",
        "payment_method_names",
        "wallet_names",
        "reference_numbers",
        "operator",
        "created_at",
    ] {
        assert!(
            schemas["OperationalPaymentListItemResponse"]["properties"]
                .get(field)
                .is_some(),
            "OperationalPaymentListItemResponse.{field} missing"
        );
    }

    for field in ["items", "total", "limit", "offset"] {
        assert!(
            schemas["OperationalPaymentsPageResponse"]["properties"]
                .get(field)
                .is_some(),
            "OperationalPaymentsPageResponse.{field} missing"
        );
    }

    for field in [
        "journal_entry_id",
        "expense_id",
        "expense_doc_number",
        "payroll_profile_id",
        "employee_name",
        "payroll_settlement_id",
        "payroll_settlement_doc_number",
        "tenders",
    ] {
        assert!(
            schemas["OperationalPaymentDetailResponse"]["properties"]
                .get(field)
                .is_some(),
            "OperationalPaymentDetailResponse.{field} missing"
        );
    }
    for schema_name in [
        "OperationalPaymentListItemResponse",
        "OperationalPaymentDetailResponse",
    ] {
        let raw = serde_json::to_string(&schemas[schema_name]["properties"]["expense_doc_number"])
            .unwrap_or_else(|_| panic!("{schema_name}.expense_doc_number missing"));
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.expense_doc_number must be nullable integer: {raw}"
        );
        let raw = serde_json::to_string(
            &schemas[schema_name]["properties"]["payroll_settlement_doc_number"],
        )
        .unwrap_or_else(|_| panic!("{schema_name}.payroll_settlement_doc_number missing"));
        assert!(
            raw.contains("\"integer\"") && raw.contains("\"null\""),
            "{schema_name}.payroll_settlement_doc_number must be nullable integer: {raw}"
        );
    }

    // WalletMovementResponse carries optional operational payment enrichment.
    let wm_props = &schemas["WalletMovementResponse"]["properties"];
    for field in [
        "payment_id",
        "payment_doc_number",
        "payroll_profile_id",
        "employee_name",
        "payroll_settlement_id",
        "payroll_settlement_doc_number",
        "expense_id",
        "reference_number",
    ] {
        assert!(
            wm_props.get(field).is_some(),
            "WalletMovementResponse.{field} missing"
        );
    }
    let wm_doc_raw = serde_json::to_string(&wm_props["payment_doc_number"]).unwrap();
    assert!(
        wm_doc_raw.contains("\"integer\"") && wm_doc_raw.contains("\"null\""),
        "WalletMovementResponse.payment_doc_number must be nullable integer: {wm_doc_raw}"
    );
}

#[test]
fn purchase_order_paths_schemas_and_tag_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    for (path, methods) in [
        ("/api/v1/purchase-orders/generation-preview", &["get"][..]),
        ("/api/v1/purchase-orders", &["get", "post"][..]),
        (
            "/api/v1/purchase-orders/{id}",
            &["get", "patch", "delete"][..],
        ),
        ("/api/v1/purchase-orders/{id}/items", &["post"][..]),
        (
            "/api/v1/purchase-orders/{id}/items/{item_id}",
            &["patch", "delete"][..],
        ),
        ("/api/v1/purchase-orders/{id}/confirm", &["post"][..]),
        ("/api/v1/purchase-orders/{id}/cancel", &["post"][..]),
        ("/api/v1/purchase-orders/{id}/convert", &["post"][..]),
    ] {
        let entry = paths
            .get(path)
            .unwrap_or_else(|| panic!("missing documented path {path}"));
        for method in methods {
            assert!(
                entry.get(*method).is_some(),
                "missing documented method {method} on {path}"
            );
        }
    }

    let tags = doc["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|t| t["name"] == "purchase_orders"),
        "missing purchase_orders tag"
    );

    let schemas = &doc["components"]["schemas"];
    for name in [
        "PurchaseOrderStatus",
        "SupplierResolutionReason",
        "PurchaseOrderItemResponse",
        "PurchaseOrderResponse",
        "PurchaseOrderListResponse",
        "CreatePurchaseOrderLineRequest",
        "CreatePurchaseOrdersRequest",
        "CreatePurchaseOrdersResponse",
        "GenerationPreviewLineResponse",
        "GenerationPreviewResponse",
        "UpdatePurchaseOrderNoteRequest",
        "AddPurchaseOrderItemRequest",
        "UpdatePurchaseOrderItemRequest",
    ] {
        assert!(!schemas[name].is_null(), "missing OpenAPI schema {name}");
    }

    assert_eq!(
        schemas["PurchaseOrderStatus"]["enum"],
        json!(["draft", "confirmed", "converted", "cancelled"])
    );
    assert_eq!(
        schemas["SupplierResolutionReason"]["enum"],
        json!([
            "preferred",
            "only_active_supplier",
            "last_supplier",
            "lowest_cost",
            "manual",
            "no_active_supplier",
            "tie"
        ])
    );

    const DECIMAL_FIELDS: &[(&str, &[&str])] = &[
        ("PurchaseOrderResponse", &["total"]),
        (
            "PurchaseOrderItemResponse",
            &["quantity", "unit_cost", "subtotal"],
        ),
        (
            "GenerationPreviewLineResponse",
            &[
                "current_stock",
                "min_stock",
                "max_stock",
                "pending_quantity",
                "suggested_quantity",
                "estimated_unit_cost",
            ],
        ),
        ("CreatePurchaseOrderLineRequest", &["quantity", "unit_cost"]),
    ];

    for (schema_name, fields) in DECIMAL_FIELDS {
        for field in *fields {
            let prop = &schemas[schema_name]["properties"][field];
            assert!(
                !prop.is_null(),
                "{schema_name}.{field} missing from OpenAPI schemas"
            );
            let raw = serde_json::to_string(prop).unwrap();
            assert!(
                raw.contains("\"string\"")
                    && !raw.contains("\"number\"")
                    && !raw.contains("\"object\""),
                "{schema_name}.{field} must be string, was: {raw}"
            );
        }
    }
}

#[test]
fn expenses_summary_path_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");
    let entry = paths
        .get("/api/v1/expenses/summary")
        .expect("missing /api/v1/expenses/summary");
    let get = entry
        .get("get")
        .expect("missing GET /api/v1/expenses/summary");
    for code in ["200", "401", "403", "422"] {
        assert!(
            get["responses"].get(code).is_some(),
            "missing {code} response on GET /api/v1/expenses/summary"
        );
    }
    assert!(
        !get["responses"]["403"]["content"]["application/problem+json"]["schema"].is_null(),
        "403 must use application/problem+json Problem schema"
    );

    let schemas = &doc["components"]["schemas"];
    for name in [
        "ExpensesSummaryResponse",
        "OperatingExpensesSummaryResponse",
        "ExpenseCategorySummaryResponse",
        "MerchandisePurchasesSummaryResponse",
        "PayrollOutflowsSummaryResponse",
        "ConsolidatedOutflowsSummaryResponse",
    ] {
        assert!(!schemas[name].is_null(), "missing OpenAPI schema {name}");
    }

    for field in [
        "date_from",
        "date_to",
        "operating_expenses",
        "by_category",
        "merchandise_purchases",
        "payroll",
        "consolidated",
    ] {
        assert!(
            !schemas["ExpensesSummaryResponse"]["properties"][field].is_null(),
            "ExpensesSummaryResponse.{field} missing"
        );
    }
    for field in [
        "category_id",
        "category_name",
        "category_is_active",
        "expense_count",
        "accrued_total",
        "paid_total",
        "pending_total",
        "overdue_total",
        "overdue_count",
    ] {
        assert!(
            !schemas["ExpenseCategorySummaryResponse"]["properties"][field].is_null(),
            "ExpenseCategorySummaryResponse.{field} missing"
        );
    }
    for field in [
        "expense_count",
        "accrued_total",
        "paid_total",
        "pending_total",
        "overdue_total",
        "overdue_count",
    ] {
        assert!(
            !schemas["OperatingExpensesSummaryResponse"]["properties"][field].is_null(),
            "OperatingExpensesSummaryResponse.{field} missing"
        );
    }
    for field in [
        "purchase_count",
        "gross_total",
        "returns_total",
        "net_total",
    ] {
        assert!(
            !schemas["MerchandisePurchasesSummaryResponse"]["properties"][field].is_null(),
            "MerchandisePurchasesSummaryResponse.{field} missing"
        );
    }
    for field in [
        "settlement_count",
        "accrued_total",
        "paid_total",
        "pending_total",
        "overdue_total",
        "overdue_count",
        "unallocated_advances_total",
    ] {
        assert!(
            !schemas["PayrollOutflowsSummaryResponse"]["properties"][field].is_null(),
            "PayrollOutflowsSummaryResponse.{field} missing"
        );
    }
    for field in [
        "operating_expenses_total",
        "merchandise_purchases_net_total",
        "payroll_total",
        "total_outflows",
    ] {
        assert!(
            !schemas["ConsolidatedOutflowsSummaryResponse"]["properties"][field].is_null(),
            "ConsolidatedOutflowsSummaryResponse.{field} missing"
        );
    }

    const MONEY_FIELDS: &[(&str, &[&str])] = &[
        (
            "OperatingExpensesSummaryResponse",
            &[
                "accrued_total",
                "paid_total",
                "pending_total",
                "overdue_total",
            ],
        ),
        (
            "ExpenseCategorySummaryResponse",
            &[
                "accrued_total",
                "paid_total",
                "pending_total",
                "overdue_total",
            ],
        ),
        (
            "MerchandisePurchasesSummaryResponse",
            &["gross_total", "returns_total", "net_total"],
        ),
        (
            "PayrollOutflowsSummaryResponse",
            &[
                "accrued_total",
                "paid_total",
                "pending_total",
                "overdue_total",
                "unallocated_advances_total",
            ],
        ),
        (
            "ConsolidatedOutflowsSummaryResponse",
            &[
                "operating_expenses_total",
                "merchandise_purchases_net_total",
                "payroll_total",
                "total_outflows",
            ],
        ),
    ];
    for (schema_name, fields) in MONEY_FIELDS {
        for field in *fields {
            let raw = serde_json::to_string(&schemas[schema_name]["properties"][*field])
                .unwrap_or_else(|_| panic!("{schema_name}.{field} missing"));
            assert!(
                raw.contains("\"string\"") && !raw.contains("\"number\""),
                "{schema_name}.{field} must be documented as string: {raw}"
            );
        }
    }
}

#[test]
fn payroll_paths_schemas_tag_and_decimals_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    for (path, methods) in [
        ("/api/v1/payroll/profiles", &["get", "post"][..]),
        ("/api/v1/payroll/profiles/{id}", &["get", "patch"][..]),
        ("/api/v1/payroll/profiles/{id}/ledger", &["get"][..]),
        ("/api/v1/payroll/profiles/{id}/payments", &["post"][..]),
        ("/api/v1/payroll/settlements", &["get", "post"][..]),
        ("/api/v1/payroll/settlements/{id}", &["get", "patch"][..]),
        ("/api/v1/payroll/settlements/{id}/payments", &["post"][..]),
        ("/api/v1/payroll/settlements/{id}/void", &["post"][..]),
    ] {
        let entry = paths
            .get(path)
            .unwrap_or_else(|| panic!("missing documented path {path}"));
        for method in methods {
            assert!(
                entry.get(*method).is_some(),
                "missing documented method {method} on {path}"
            );
        }
    }

    let tags = doc["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|t| t["name"] == "payroll"),
        "missing payroll tag"
    );

    let schemas = &doc["components"]["schemas"];
    assert_eq!(
        schemas["PayFrequency"]["enum"],
        json!(["monthly", "biweekly", "weekly", "daily"])
    );
    assert_eq!(
        schemas["PayrollSettlementStatus"]["enum"],
        json!(["pending", "partial", "paid", "voided"])
    );
    for schema_name in [
        "PayrollSettlementListResponse",
        "PayrollSettlementListItemResponse",
        "UpdatePayrollSettlementRequest",
        "RecordPayrollProfilePaymentRequest",
        "PayrollProfilePaymentAllocationResponse",
        "PayrollProfilePaymentResponse",
        "RecordPayrollSettlementPaymentRequest",
        "VoidPayrollSettlementRequest",
    ] {
        assert!(
            !schemas[schema_name].is_null(),
            "missing OpenAPI schema {schema_name}"
        );
    }
    for field in ["items", "has_more", "next_before_id"] {
        assert!(
            !schemas["PayrollSettlementListResponse"]["properties"][field].is_null(),
            "PayrollSettlementListResponse.{field} missing"
        );
    }
    for field in [
        "id",
        "doc_number",
        "payroll_profile_id",
        "user_id",
        "username",
        "display_name",
        "period_start",
        "period_end",
        "settlement_date",
        "due_date",
        "base_amount",
        "additions_total",
        "deductions_total",
        "net_total",
        "paid_total",
        "outstanding_total",
        "is_voided",
        "status",
        "is_overdue",
        "note",
        "operator",
        "created_at",
        "updated_at",
    ] {
        assert!(
            !schemas["PayrollSettlementListItemResponse"]["properties"][field].is_null(),
            "PayrollSettlementListItemResponse.{field} missing"
        );
    }

    const DECIMAL_FIELDS: &[(&str, &[&str])] = &[
        (
            "PayrollProfileResponse",
            &[
                "base_salary",
                "accrued_total",
                "paid_total",
                "allocated_total",
                "payable_balance",
                "advance_credit",
                "net_balance",
            ],
        ),
        (
            "PayrollProfileSummaryResponse",
            &[
                "base_salary",
                "accrued_total",
                "paid_total",
                "allocated_total",
                "payable_balance",
                "advance_credit",
                "net_balance",
            ],
        ),
        (
            "PayrollProfileLedgerResponse",
            &[
                "accrued_total",
                "paid_total",
                "allocated_total",
                "payable_balance",
                "advance_credit",
                "net_balance",
            ],
        ),
        ("PayrollLedgerEntryResponse", &["debit", "credit"]),
        ("CreatePayrollProfileRequest", &["base_salary"]),
        ("UpdatePayrollProfileRequest", &["base_salary"]),
        ("CreatePayrollSettlementRequest", &["base_amount"]),
        ("CreatePayrollSettlementItemRequest", &["amount"]),
        ("PayrollSettlementTenderRequest", &["amount"]),
        ("PayrollProfilePaymentAllocationResponse", &["amount"]),
        (
            "PayrollProfilePaymentResponse",
            &[
                "applied_total",
                "unallocated_total",
                "payable_balance",
                "advance_credit",
                "net_balance",
            ],
        ),
        ("PayrollSettlementItemResponse", &["amount"]),
        ("PayrollSettlementTenderResponse", &["amount"]),
        ("PayrollSettlementPaymentResponse", &["total"]),
        ("PayrollSettlementAllocationResponse", &["amount"]),
        (
            "PayrollSettlementResponse",
            &[
                "base_amount",
                "additions_total",
                "deductions_total",
                "net_total",
                "paid_total",
                "outstanding_total",
            ],
        ),
        (
            "PayrollSettlementListItemResponse",
            &[
                "base_amount",
                "additions_total",
                "deductions_total",
                "net_total",
                "paid_total",
                "outstanding_total",
            ],
        ),
    ];

    for (schema_name, fields) in DECIMAL_FIELDS {
        for field in *fields {
            let raw = serde_json::to_string(&schemas[schema_name]["properties"][field])
                .unwrap_or_else(|_| panic!("{schema_name}.{field} missing"));
            assert!(
                raw.contains("\"string\"")
                    && !raw.contains("\"number\"")
                    && !raw.contains("\"object\""),
                "{schema_name}.{field} must be string: {raw}"
            );
        }
    }
}

#[test]
fn commercial_pdf_endpoints_query_parameters_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");
    for (path, operation_id, tag) in [
        (
            "/api/v1/purchases/{id}/pdf",
            "purchases_get_purchase_pdf",
            "purchases",
        ),
        (
            "/api/v1/purchase-orders/{id}/pdf",
            "purchase_orders_get_purchase_order_pdf",
            "purchase_orders",
        ),
        (
            "/api/v1/credit-notes/{id}/pdf",
            "credit_notes_get_credit_note_pdf",
            "credit_notes",
        ),
        (
            "/api/v1/purchase-returns/{id}/pdf",
            "purchase_returns_get_purchase_return_pdf",
            "purchase_returns",
        ),
    ] {
        let operation = paths
            .get(path)
            .and_then(|entry| entry.get("get"))
            .unwrap_or_else(|| panic!("missing GET {path}"));
        assert_eq!(operation["operationId"], operation_id);
        let tags = operation["tags"].as_array().expect("tags array");
        assert!(
            tags.iter().any(|entry| entry == tag),
            "GET {path} must be tagged under {tag}"
        );

        let parameters = operation["parameters"].as_array().expect("parameters");
        let query_names: Vec<&str> = parameters
            .iter()
            .filter(|param| param["in"] == "query")
            .filter_map(|param| param["name"].as_str())
            .collect();
        for name in ["format", "disposition", "lang"] {
            assert!(
                query_names.contains(&name),
                "GET {path} missing query parameter {name}"
            );
        }
        let path_names: Vec<&str> = parameters
            .iter()
            .filter(|param| param["in"] == "path")
            .filter_map(|param| param["name"].as_str())
            .collect();
        assert_eq!(path_names, vec!["id"]);

        for status in ["200", "400", "401", "404"] {
            assert!(
                !operation["responses"][status].is_null(),
                "GET {path} missing {status} response"
            );
        }
        assert!(
            !operation["responses"]["200"]["content"]["application/pdf"].is_null(),
            "GET {path} 200 response must document application/pdf"
        );
    }
    for path in [
        "/api/v1/purchases/{id}/pdf",
        "/api/v1/purchase-orders/{id}/pdf",
    ] {
        let operation = &paths[path]["get"];
        assert!(
            !operation["responses"]["409"].is_null(),
            "GET {path} missing 409 response"
        );
    }

    let schemas = &doc["components"]["schemas"];
    assert_eq!(schemas["PdfFormat"]["enum"], json!(["a4", "ticket80"]));
    assert_eq!(
        schemas["PdfDisposition"]["enum"],
        json!(["inline", "attachment"])
    );
}

#[test]
fn payroll_pdf_endpoint_query_parameters_responses_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");
    let operation = paths
        .get("/api/v1/payroll/settlements/{id}/pdf")
        .and_then(|entry| entry.get("get"))
        .expect("missing GET /api/v1/payroll/settlements/{id}/pdf");

    assert_eq!(operation["operationId"], "payroll_get_settlement_pdf");
    let tags = operation["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|tag| tag == "payroll"),
        "GET /api/v1/payroll/settlements/{{id}}/pdf must be tagged under payroll"
    );

    let parameters = operation["parameters"].as_array().expect("parameters");
    let query_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "query")
        .filter_map(|param| param["name"].as_str())
        .collect();
    for name in ["format", "disposition", "lang"] {
        assert!(
            query_names.contains(&name),
            "GET /api/v1/payroll/settlements/{{id}}/pdf missing query parameter {name}"
        );
    }
    let path_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "path")
        .filter_map(|param| param["name"].as_str())
        .collect();
    assert_eq!(path_names, vec!["id"]);

    for status in ["200", "400", "401", "403", "404"] {
        assert!(
            !operation["responses"][status].is_null(),
            "GET /api/v1/payroll/settlements/{{id}}/pdf missing {status} response"
        );
    }
    assert!(
        !operation["responses"]["200"]["content"]["application/pdf"].is_null(),
        "200 response must document application/pdf"
    );
    assert!(
        !operation["responses"]["403"]["content"]["application/problem+json"]["schema"].is_null(),
        "403 must use application/problem+json Problem schema"
    );
}

#[test]
fn treasury_expenses_pdf_endpoints_query_parameters_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");
    for (path, operation_id, tag, path_params) in [
        (
            "/api/v1/payments/{id}/pdf",
            "payments_get_payment_pdf",
            "payments",
            vec!["id"],
        ),
        (
            "/api/v1/customers/{id}/receipts/{receipt_id}/pdf",
            "customer_accounts_get_receipt_pdf",
            "customer_accounts",
            vec!["id", "receipt_id"],
        ),
        (
            "/api/v1/suppliers/{id}/payments/{payment_id}/pdf",
            "supplier_accounts_get_payment_pdf",
            "supplier_accounts",
            vec!["id", "payment_id"],
        ),
        (
            "/api/v1/expenses/{id}/pdf",
            "expenses_get_expense_pdf",
            "expenses",
            vec!["id"],
        ),
    ] {
        let operation = paths
            .get(path)
            .and_then(|entry| entry.get("get"))
            .unwrap_or_else(|| panic!("missing GET {path}"));
        assert_eq!(operation["operationId"], operation_id);
        let tags = operation["tags"].as_array().expect("tags array");
        assert!(
            tags.iter().any(|entry| entry == tag),
            "GET {path} must be tagged under {tag}"
        );

        let parameters = operation["parameters"].as_array().expect("parameters");
        let query_names: Vec<&str> = parameters
            .iter()
            .filter(|param| param["in"] == "query")
            .filter_map(|param| param["name"].as_str())
            .collect();
        for name in ["format", "disposition", "lang"] {
            assert!(
                query_names.contains(&name),
                "GET {path} missing query parameter {name}"
            );
        }
        let path_names: Vec<&str> = parameters
            .iter()
            .filter(|param| param["in"] == "path")
            .filter_map(|param| param["name"].as_str())
            .collect();
        assert_eq!(path_names, path_params);

        for status in ["200", "400", "401", "404"] {
            assert!(
                !operation["responses"][status].is_null(),
                "GET {path} missing {status} response"
            );
        }
        assert!(
            !operation["responses"]["200"]["content"]["application/pdf"].is_null(),
            "GET {path} 200 response must document application/pdf"
        );
    }

    let schemas = &doc["components"]["schemas"];
    assert_eq!(schemas["PdfFormat"]["enum"], json!(["a4", "ticket80"]));
    assert_eq!(
        schemas["PdfDisposition"]["enum"],
        json!(["inline", "attachment"])
    );
}

#[test]
fn sales_pdf_endpoint_query_parameters_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");
    let operation = paths
        .get("/api/v1/sales/{id}/pdf")
        .and_then(|entry| entry.get("get"))
        .expect("missing GET /api/v1/sales/{id}/pdf");

    assert_eq!(operation["operationId"], "sales_get_sale_pdf");
    let tags = operation["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|tag| tag == "sales"),
        "sales PDF must be tagged under sales"
    );

    let parameters = operation["parameters"].as_array().expect("parameters");
    let query_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "query")
        .filter_map(|param| param["name"].as_str())
        .collect();
    for name in ["format", "disposition", "lang"] {
        assert!(
            query_names.contains(&name),
            "GET /api/v1/sales/{{id}}/pdf missing query parameter {name}"
        );
    }
    let path_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "path")
        .filter_map(|param| param["name"].as_str())
        .collect();
    assert_eq!(path_names, vec!["id"]);

    for status in ["200", "400", "401", "404", "409"] {
        assert!(
            !operation["responses"][status].is_null(),
            "GET /api/v1/sales/{{id}}/pdf missing {status} response"
        );
    }
    assert!(
        !operation["responses"]["200"]["content"]["application/pdf"].is_null(),
        "200 response must document application/pdf"
    );

    let schemas = &doc["components"]["schemas"];
    assert_eq!(schemas["PdfFormat"]["enum"], json!(["a4", "ticket80"]));
    assert_eq!(
        schemas["PdfDisposition"]["enum"],
        json!(["inline", "attachment"])
    );
}

#[test]
fn debit_note_pdf_endpoint_query_parameters_responses_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");
    let path = "/api/v1/customers/{id}/debit-notes/{debit_note_id}/pdf";
    let operation = paths
        .get(path)
        .and_then(|entry| entry.get("get"))
        .unwrap_or_else(|| panic!("missing GET {path}"));

    assert_eq!(operation["operationId"], "debit_notes_get_debit_note_pdf");
    let tags = operation["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|tag| tag == "debit_notes"),
        "debit note PDF must be tagged under debit_notes"
    );

    let parameters = operation["parameters"].as_array().expect("parameters");
    let query_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "query")
        .filter_map(|param| param["name"].as_str())
        .collect();
    for name in ["format", "disposition", "lang"] {
        assert!(
            query_names.contains(&name),
            "GET {path} missing query parameter {name}"
        );
    }
    let path_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "path")
        .filter_map(|param| param["name"].as_str())
        .collect();
    assert_eq!(path_names, vec!["id", "debit_note_id"]);

    for status in ["200", "400", "401", "404"] {
        assert!(
            !operation["responses"][status].is_null(),
            "GET {path} missing {status} response"
        );
    }
    assert!(
        !operation["responses"]["200"]["content"]["application/pdf"].is_null(),
        "200 response must document application/pdf"
    );
}

#[test]
fn customer_unpaid_sales_endpoints_and_schemas_are_documented() {
    let doc = spec_json();
    let paths = doc["paths"].as_object().expect("paths object");

    let list = paths
        .get("/api/v1/customers/{id}/unpaid-sales")
        .and_then(|entry| entry.get("get"))
        .expect("missing GET /api/v1/customers/{id}/unpaid-sales");
    assert_eq!(list["operationId"], "customer_accounts_get_unpaid_sales");
    let tags = list["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|tag| tag == "customer_accounts"),
        "GET /api/v1/customers/{{id}}/unpaid-sales must be tagged under customer_accounts"
    );
    let parameters = list["parameters"].as_array().expect("parameters");
    let path_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "path")
        .filter_map(|param| param["name"].as_str())
        .collect();
    assert_eq!(path_names, vec!["id"]);
    for status in ["200", "401", "404"] {
        assert!(
            !list["responses"][status].is_null(),
            "GET /api/v1/customers/{{id}}/unpaid-sales missing {status} response"
        );
    }
    assert_eq!(
        list["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CustomerUnpaidSalesResponse",
        "GET /api/v1/customers/{{id}}/unpaid-sales 200 response must reference CustomerUnpaidSalesResponse"
    );

    let pdf = paths
        .get("/api/v1/customers/{id}/unpaid-sales/pdf")
        .and_then(|entry| entry.get("get"))
        .expect("missing GET /api/v1/customers/{id}/unpaid-sales/pdf");
    assert_eq!(pdf["operationId"], "customer_accounts_get_unpaid_sales_pdf");
    let tags = pdf["tags"].as_array().expect("tags array");
    assert!(
        tags.iter().any(|tag| tag == "customer_accounts"),
        "GET /api/v1/customers/{{id}}/unpaid-sales/pdf must be tagged under customer_accounts"
    );
    let parameters = pdf["parameters"].as_array().expect("parameters");
    let query_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "query")
        .filter_map(|param| param["name"].as_str())
        .collect();
    for name in ["format", "disposition", "lang"] {
        assert!(
            query_names.contains(&name),
            "GET /api/v1/customers/{{id}}/unpaid-sales/pdf missing query parameter {name}"
        );
    }
    let path_names: Vec<&str> = parameters
        .iter()
        .filter(|param| param["in"] == "path")
        .filter_map(|param| param["name"].as_str())
        .collect();
    assert_eq!(path_names, vec!["id"]);
    for status in ["200", "400", "401", "404"] {
        assert!(
            !pdf["responses"][status].is_null(),
            "GET /api/v1/customers/{{id}}/unpaid-sales/pdf missing {status} response"
        );
    }
    assert!(
        !pdf["responses"]["200"]["content"]["application/pdf"].is_null(),
        "GET /api/v1/customers/{{id}}/unpaid-sales/pdf 200 response must document application/pdf"
    );

    let schemas = &doc["components"]["schemas"];
    for name in [
        "CustomerUnpaidSalesResponse",
        "UnpaidSaleDetailResponse",
        "UnpaidSaleItemResponse",
        "UnpaidSaleDebitNoteResponse",
    ] {
        assert!(!schemas[name].is_null(), "missing OpenAPI schema {name}");
    }
    for field in [
        "customer_id",
        "customer_name",
        "customer_tax_id",
        "outstanding_total",
        "sales",
    ] {
        assert!(
            !schemas["CustomerUnpaidSalesResponse"]["properties"][field].is_null(),
            "CustomerUnpaidSalesResponse.{field} missing"
        );
    }
    for field in [
        "sale_id",
        "doc_number",
        "completed_at",
        "due_date",
        "charged",
        "cancelled",
        "allocated",
        "outstanding",
        "items",
        "debit_notes",
    ] {
        assert!(
            !schemas["UnpaidSaleDetailResponse"]["properties"][field].is_null(),
            "UnpaidSaleDetailResponse.{field} missing"
        );
    }
    for field in [
        "id",
        "product_id",
        "product_name",
        "product_sku",
        "unit_code",
        "quantity",
        "unit_price",
        "subtotal",
    ] {
        assert!(
            !schemas["UnpaidSaleItemResponse"]["properties"][field].is_null(),
            "UnpaidSaleItemResponse.{field} missing"
        );
    }
    for field in [
        "id",
        "doc_number",
        "created_at",
        "unpaid_ratio",
        "total",
        "items",
    ] {
        assert!(
            !schemas["UnpaidSaleDebitNoteResponse"]["properties"][field].is_null(),
            "UnpaidSaleDebitNoteResponse.{field} missing"
        );
    }
    for (schema_name, fields) in [
        ("CustomerUnpaidSalesResponse", &["outstanding_total"][..]),
        (
            "UnpaidSaleDetailResponse",
            &["charged", "cancelled", "allocated", "outstanding"][..],
        ),
        (
            "UnpaidSaleItemResponse",
            &["quantity", "unit_price", "subtotal"][..],
        ),
        (
            "UnpaidSaleDebitNoteResponse",
            &["unpaid_ratio", "total"][..],
        ),
    ] {
        for field in fields {
            let raw = serde_json::to_string(&schemas[schema_name]["properties"][field])
                .unwrap_or_else(|_| panic!("{schema_name}.{field} missing"));
            assert!(
                raw.contains("\"string\"") && !raw.contains("\"number\""),
                "{schema_name}.{field} must be documented as string: {raw}"
            );
        }
    }
}
