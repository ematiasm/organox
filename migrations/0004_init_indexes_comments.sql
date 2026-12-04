-- Baseline migration 4/4: indexes and comments (`CREATE INDEX`,
-- `CREATE UNIQUE INDEX`, and `COMMENT ON ...`).
--
-- Together with the other three numbered files this is the pre-production
-- baseline squashed from the previous 43 migrations: it reproduces exactly
-- the schema those migrations produced, taken from a `pg_dump --schema-only`
-- of a database built by applying all of them. From here on, applied
-- migrations are immutable: a schema change is a new migration, never an
-- edit to these baseline files.

--
-- Name: TYPE movement_reason; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TYPE public.movement_reason IS 'Why stock moved, and in which direction: purchase and return add; sale, purchase_return and loss subtract; adjustment is either direction, for correcting an inventory count.';

--
-- Name: COLUMN products.cost; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.products.cost IS 'Manual unit cost. The sale price keeps its ratio to this value; the markup percent is derived, never stored.';

--
-- Name: COLUMN sessions.token_hash; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sessions.token_hash IS 'SHA-256 of the token handed to the client. The clear token exists only in the cookie, so a leak of this column cannot authenticate.';

--
-- Name: COLUMN sessions.user_agent; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.sessions.user_agent IS 'Captured to detect cookie theft: the session counts as compromised when it changes. Truncated to 512 characters at capture.';

--
-- Name: credit_note_items_product_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_note_items_product_idx ON public.credit_note_items USING btree (product_id);

--
-- Name: credit_notes_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_notes_created_at_idx ON public.credit_notes USING btree (created_at DESC);

--
-- Name: credit_notes_sale_idempotency_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX credit_notes_sale_idempotency_key_unique ON public.credit_notes USING btree (sale_id, idempotency_key) WHERE (idempotency_key IS NOT NULL);

--
-- Name: credit_notes_sale_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX credit_notes_sale_idx ON public.credit_notes USING btree (sale_id);

--
-- Name: customer_account_allocations_sale_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customer_account_allocations_sale_idx ON public.customer_account_allocations USING btree (sale_id);

--
-- Name: customer_account_credit_refund_allocations_receipt_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customer_account_credit_refund_allocations_receipt_idx ON public.customer_account_credit_refund_allocations USING btree (receipt_entry_id);

--
-- Name: customer_account_entries_customer_created_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customer_account_entries_customer_created_id_idx ON public.customer_account_entries USING btree (customer_id, created_at DESC, id DESC);

--
-- Name: customer_account_entries_customer_kind_created_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customer_account_entries_customer_kind_created_id_idx ON public.customer_account_entries USING btree (customer_id, kind, created_at DESC, id DESC);

--
-- Name: customer_account_entries_one_charge_per_sale; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customer_account_entries_one_charge_per_sale ON public.customer_account_entries USING btree (sale_id) WHERE (kind = 'sale_charge'::public.customer_account_entry_kind);

--
-- Name: customer_account_entries_one_credit_note_credit_per_note; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customer_account_entries_one_credit_note_credit_per_note ON public.customer_account_entries USING btree (credit_note_id) WHERE (kind = 'credit_note_credit'::public.customer_account_entry_kind);

--
-- Name: customer_account_entries_one_entry_per_movement; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customer_account_entries_one_entry_per_movement ON public.customer_account_entries USING btree (wallet_movement_id) WHERE (wallet_movement_id IS NOT NULL);

--
-- Name: customer_account_entries_one_entry_per_note; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customer_account_entries_one_entry_per_note ON public.customer_account_entries USING btree (credit_note_id) WHERE (kind = 'credit_note'::public.customer_account_entry_kind);

--
-- Name: customer_account_entries_receipt_idempotency; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customer_account_entries_receipt_idempotency ON public.customer_account_entries USING btree (customer_id, idempotency_key) WHERE (idempotency_key IS NOT NULL);

--
-- Name: customer_account_entries_sale_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customer_account_entries_sale_idx ON public.customer_account_entries USING btree (sale_id) WHERE (sale_id IS NOT NULL);

--
-- Name: customers_active_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customers_active_idx ON public.customers USING btree (is_active);

--
-- Name: customers_name_lower_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX customers_name_lower_idx ON public.customers USING btree (lower(name));

--
-- Name: customers_tax_id_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX customers_tax_id_unique ON public.customers USING btree (upper(tax_id)) WHERE (tax_id IS NOT NULL);

--
-- Name: login_attempts_updated_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX login_attempts_updated_at_idx ON public.login_attempts USING btree (updated_at);

--
-- Name: payment_methods_name_lower_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX payment_methods_name_lower_unique ON public.payment_methods USING btree (lower(name));

--
-- Name: payment_methods_wallet_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX payment_methods_wallet_idx ON public.payment_methods USING btree (wallet_id);

--
-- Name: products_kind_active_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_kind_active_idx ON public.products USING btree (kind, is_active);

--
-- Name: products_name_lower_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX products_name_lower_idx ON public.products USING btree (lower(name));

--
-- Name: products_sku_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX products_sku_unique ON public.products USING btree (sku) WHERE (sku IS NOT NULL);

--
-- Name: purchase_items_product_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_items_product_id_idx ON public.purchase_items USING btree (product_id);

--
-- Name: purchase_return_items_product_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_return_items_product_idx ON public.purchase_return_items USING btree (product_id);

--
-- Name: purchase_returns_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_returns_created_at_idx ON public.purchase_returns USING btree (created_at DESC, id DESC);

--
-- Name: purchase_returns_purchase_idempotency_key_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX purchase_returns_purchase_idempotency_key_unique ON public.purchase_returns USING btree (purchase_id, idempotency_key) WHERE (idempotency_key IS NOT NULL);

--
-- Name: purchase_returns_purchase_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchase_returns_purchase_idx ON public.purchase_returns USING btree (purchase_id);

--
-- Name: purchases_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_created_at_idx ON public.purchases USING btree (created_at DESC, id DESC);

--
-- Name: purchases_created_by_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_created_by_idx ON public.purchases USING btree (created_by);

--
-- Name: purchases_one_open_draft_per_user_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX purchases_one_open_draft_per_user_idx ON public.purchases USING btree (created_by) WHERE (status = 'draft'::public.purchase_status);

--
-- Name: purchases_status_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_status_idx ON public.purchases USING btree (status);

--
-- Name: purchases_supplier_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX purchases_supplier_id_idx ON public.purchases USING btree (supplier_id) WHERE (supplier_id IS NOT NULL);

--
-- Name: sale_items_product_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sale_items_product_id_idx ON public.sale_items USING btree (product_id);

--
-- Name: sales_completed_at_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_completed_at_id_idx ON public.sales USING btree (completed_at DESC, id DESC) WHERE (status = 'completed'::public.sale_status);

--
-- Name: sales_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_created_at_idx ON public.sales USING btree (created_at DESC);

--
-- Name: sales_created_by_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_created_by_idx ON public.sales USING btree (created_by);

--
-- Name: sales_customer_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_customer_id_idx ON public.sales USING btree (customer_id) WHERE (customer_id IS NOT NULL);

--
-- Name: sales_one_open_draft_per_user_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX sales_one_open_draft_per_user_idx ON public.sales USING btree (created_by) WHERE (status = 'draft'::public.sale_status);

--
-- Name: sales_status_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sales_status_idx ON public.sales USING btree (status);

--
-- Name: sessions_expires_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sessions_expires_at_idx ON public.sessions USING btree (expires_at);

--
-- Name: sessions_user_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sessions_user_id_idx ON public.sessions USING btree (user_id);

--
-- Name: stock_movements_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_created_at_idx ON public.stock_movements USING btree (created_at DESC);

--
-- Name: stock_movements_product_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX stock_movements_product_idx ON public.stock_movements USING btree (product_id, created_at DESC);

--
-- Name: supplier_account_allocations_purchase_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX supplier_account_allocations_purchase_idx ON public.supplier_account_allocations USING btree (purchase_id);

--
-- Name: supplier_account_credit_refund_allocations_source_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX supplier_account_credit_refund_allocations_source_idx ON public.supplier_account_credit_refund_allocations USING btree (source_entry_id);

--
-- Name: supplier_account_entries_idempotency; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX supplier_account_entries_idempotency ON public.supplier_account_entries USING btree (supplier_id, idempotency_key) WHERE (idempotency_key IS NOT NULL);

--
-- Name: supplier_account_entries_one_charge_per_purchase; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX supplier_account_entries_one_charge_per_purchase ON public.supplier_account_entries USING btree (purchase_id) WHERE (kind = 'purchase_charge'::public.supplier_account_entry_kind);

--
-- Name: supplier_account_entries_one_entry_per_movement; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX supplier_account_entries_one_entry_per_movement ON public.supplier_account_entries USING btree (wallet_movement_id) WHERE (wallet_movement_id IS NOT NULL);

--
-- Name: supplier_account_entries_one_return_cancel_per_return; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX supplier_account_entries_one_return_cancel_per_return ON public.supplier_account_entries USING btree (purchase_return_id) WHERE (kind = 'purchase_return'::public.supplier_account_entry_kind);

--
-- Name: supplier_account_entries_one_return_credit_per_return; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX supplier_account_entries_one_return_credit_per_return ON public.supplier_account_entries USING btree (purchase_return_id) WHERE (kind = 'purchase_return_credit'::public.supplier_account_entry_kind);

--
-- Name: supplier_account_entries_purchase_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX supplier_account_entries_purchase_idx ON public.supplier_account_entries USING btree (purchase_id) WHERE (purchase_id IS NOT NULL);

--
-- Name: supplier_account_entries_purchase_return_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX supplier_account_entries_purchase_return_idx ON public.supplier_account_entries USING btree (purchase_return_id) WHERE (purchase_return_id IS NOT NULL);

--
-- Name: supplier_account_entries_supplier_created_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX supplier_account_entries_supplier_created_id_idx ON public.supplier_account_entries USING btree (supplier_id, created_at DESC, id DESC);

--
-- Name: supplier_account_entries_supplier_kind_created_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX supplier_account_entries_supplier_kind_created_id_idx ON public.supplier_account_entries USING btree (supplier_id, kind, created_at DESC, id DESC);

--
-- Name: suppliers_active_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_active_idx ON public.suppliers USING btree (is_active);

--
-- Name: suppliers_name_lower_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX suppliers_name_lower_idx ON public.suppliers USING btree (lower(name));

--
-- Name: suppliers_tax_id_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX suppliers_tax_id_unique ON public.suppliers USING btree (upper(tax_id)) WHERE (tax_id IS NOT NULL);

--
-- Name: users_email_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX users_email_unique ON public.users USING btree (email);

--
-- Name: wallet_movements_created_at_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_created_at_idx ON public.wallet_movements USING btree (created_at DESC);

--
-- Name: wallet_movements_credit_note_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_credit_note_idx ON public.wallet_movements USING btree (credit_note_id) WHERE (credit_note_id IS NOT NULL);

--
-- Name: wallet_movements_customer_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_customer_idx ON public.wallet_movements USING btree (customer_id) WHERE (customer_id IS NOT NULL);

--
-- Name: wallet_movements_purchase_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_purchase_id_idx ON public.wallet_movements USING btree (purchase_id) WHERE (purchase_id IS NOT NULL);

--
-- Name: wallet_movements_purchase_return_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_purchase_return_id_idx ON public.wallet_movements USING btree (purchase_return_id) WHERE (purchase_return_id IS NOT NULL);

--
-- Name: wallet_movements_sale_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_sale_idx ON public.wallet_movements USING btree (sale_id) WHERE (sale_id IS NOT NULL);

--
-- Name: wallet_movements_supplier_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_supplier_idx ON public.wallet_movements USING btree (supplier_id) WHERE (supplier_id IS NOT NULL);

--
-- Name: wallet_movements_wallet_created_id_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX wallet_movements_wallet_created_id_idx ON public.wallet_movements USING btree (wallet_id, created_at DESC, id DESC);

--
-- Name: wallets_name_lower_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX wallets_name_lower_unique ON public.wallets USING btree (lower(name));
