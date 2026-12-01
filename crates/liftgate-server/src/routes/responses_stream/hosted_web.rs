use super::*;

impl ResponseItems {
    pub(super) async fn web_search(
        &mut self,
        tx: &mpsc::Sender<Result<Bytes, Infallible>>,
        opts: &OpenAiRenderOptions,
        call_id: String,
        status: String,
        query: Option<String>,
    ) {
        close_active_reasoning(
            tx,
            &mut self.seq,
            &mut self.active_reasoning,
            opts.include_encrypted_reasoning,
            &mut self.finalized_items,
        )
        .await;
        close_active_message(
            tx,
            &mut self.seq,
            &mut self.active_message,
            self.used_web_grounding,
            Some("commentary"),
            &mut self.finalized_items,
        )
        .await;
        if !opts.emit_web_search_items {
            return;
        }
        self.used_web_grounding = true;

        let is_terminal = matches!(status.as_str(), "completed" | "failed");
        if !is_terminal {
            if let Some(entry) = self.open_searches.get_mut(&call_id) {
                if query.is_some() {
                    entry.2 = query;
                }
            } else {
                let idx = self.output_index;
                self.output_index += 1;
                let ws_id = format!("ws_{}", sanitize_call_suffix(&call_id));
                let resolved_q = query.or_else(|| opts.query_hint.clone());
                let added_item = ResponseOutputItem::WebSearchCall {
                    id: ws_id.clone(),
                    status: "in_progress".to_owned(),
                    action: Some(WebSearchAction {
                        action_type: "search".to_owned(),
                        query: resolved_q.clone(),
                        url: None,
                        pattern: None,
                        sources: None,
                    }),
                };
                let _ = send_sse_frame(
                    tx,
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item": &added_item,
                    }),
                )
                .await;
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.in_progress",
                    &json!({
                        "type": "response.web_search_call.in_progress",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.searching",
                    &json!({
                        "type": "response.web_search_call.searching",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
                self.open_searches.insert(call_id, (idx, ws_id, resolved_q));
            }
        } else {
            let (idx, ws_id, prev_q) = if let Some(opened) = self.open_searches.remove(&call_id) {
                opened
            } else {
                let idx = self.output_index;
                self.output_index += 1;
                let ws_id = format!("ws_{}", sanitize_call_suffix(&call_id));
                let init_q = query.clone().or_else(|| opts.query_hint.clone());
                let added_item = ResponseOutputItem::WebSearchCall {
                    id: ws_id.clone(),
                    status: "in_progress".to_owned(),
                    action: Some(WebSearchAction {
                        action_type: "search".to_owned(),
                        query: init_q.clone(),
                        url: None,
                        pattern: None,
                        sources: None,
                    }),
                };
                let _ = send_sse_frame(
                    tx,
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item": &added_item,
                    }),
                )
                .await;
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.in_progress",
                    &json!({
                        "type": "response.web_search_call.in_progress",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.searching",
                    &json!({
                        "type": "response.web_search_call.searching",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
                (idx, ws_id, init_q)
            };
            let done_status = if status == "failed" {
                "failed"
            } else {
                "completed"
            };
            let done_item = ResponseOutputItem::WebSearchCall {
                id: ws_id.clone(),
                status: done_status.to_owned(),
                action: Some(WebSearchAction {
                    action_type: "search".to_owned(),
                    query: query.or(prev_q).or_else(|| opts.query_hint.clone()),
                    url: None,
                    pattern: None,
                    sources: None,
                }),
            };
            if done_status == "completed" {
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.completed",
                    &json!({
                        "type": "response.web_search_call.completed",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
            }
            let _ = send_sse_frame(
                tx,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "sequence_number": next_seq(&mut self.seq),
                    "output_index": idx,
                    "item": &done_item,
                }),
            )
            .await;
            self.finalized_items.push(done_item);
        }
    }
    pub(super) async fn web_fetch_start(
        &mut self,
        tx: &mpsc::Sender<Result<Bytes, Infallible>>,
        opts: &OpenAiRenderOptions,
        call_id: String,
        url: String,
        pattern: Option<String>,
    ) {
        close_active_reasoning(
            tx,
            &mut self.seq,
            &mut self.active_reasoning,
            opts.include_encrypted_reasoning,
            &mut self.finalized_items,
        )
        .await;
        close_active_message(
            tx,
            &mut self.seq,
            &mut self.active_message,
            self.used_web_grounding,
            Some("commentary"),
            &mut self.finalized_items,
        )
        .await;
        if !(opts.emit_web_fetch_items || opts.emit_web_search_items) {
            return;
        }
        self.used_web_grounding = true;

        let idx = self.output_index;
        self.output_index += 1;
        let ws_id = format!("ws_{}", sanitize_call_suffix(&call_id));
        let added_item = ResponseOutputItem::WebSearchCall {
            id: ws_id.clone(),
            status: "in_progress".to_owned(),
            action: Some(build_openai_web_fetch_action(url.clone(), pattern.clone())),
        };
        let _ = send_sse_frame(
            tx,
            "response.output_item.added",
            &json!({
                "type": "response.output_item.added",
                "sequence_number": next_seq(&mut self.seq),
                "output_index": idx,
                "item": &added_item,
            }),
        )
        .await;
        let _ = send_sse_frame(
            tx,
            "response.web_search_call.in_progress",
            &json!({
                "type": "response.web_search_call.in_progress",
                "sequence_number": next_seq(&mut self.seq),
                "output_index": idx,
                "item_id": ws_id,
            }),
        )
        .await;
        let _ = send_sse_frame(
            tx,
            "response.web_search_call.searching",
            &json!({
                "type": "response.web_search_call.searching",
                "sequence_number": next_seq(&mut self.seq),
                "output_index": idx,
                "item_id": ws_id,
            }),
        )
        .await;
        self.open_fetches
            .insert(call_id, (idx, ws_id, url, pattern));
    }
    pub(super) async fn web_fetch_complete(
        &mut self,
        tx: &mpsc::Sender<Result<Bytes, Infallible>>,
        opts: &OpenAiRenderOptions,
        call_id: String,
        pattern: Option<String>,
        outcome: WebFetchOutcome,
    ) {
        close_active_reasoning(
            tx,
            &mut self.seq,
            &mut self.active_reasoning,
            opts.include_encrypted_reasoning,
            &mut self.finalized_items,
        )
        .await;
        close_active_message(
            tx,
            &mut self.seq,
            &mut self.active_message,
            self.used_web_grounding,
            Some("commentary"),
            &mut self.finalized_items,
        )
        .await;
        if !(opts.emit_web_fetch_items || opts.emit_web_search_items) {
            return;
        }
        self.used_web_grounding = true;
        let (outcome_url, done_status) = (
            outcome.url().to_owned(),
            if outcome.is_success() {
                "completed"
            } else {
                "failed"
            },
        );
        let (idx, ws_id, url, resolved_pat) =
            if let Some((idx, ws_id, prev_url, prev_pat)) = self.open_fetches.remove(&call_id) {
                let u = if prev_url.is_empty() {
                    outcome_url
                } else {
                    prev_url
                };
                (idx, ws_id, u, pattern.or(prev_pat))
            } else {
                let idx = self.output_index;
                self.output_index += 1;
                let ws_id = format!("ws_{}", sanitize_call_suffix(&call_id));
                let added_item = ResponseOutputItem::WebSearchCall {
                    id: ws_id.clone(),
                    status: "in_progress".to_owned(),
                    action: Some(build_openai_web_fetch_action(
                        outcome_url.clone(),
                        pattern.clone(),
                    )),
                };
                let _ = send_sse_frame(
                    tx,
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item": &added_item,
                    }),
                )
                .await;
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.in_progress",
                    &json!({
                        "type": "response.web_search_call.in_progress",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
                let _ = send_sse_frame(
                    tx,
                    "response.web_search_call.searching",
                    &json!({
                        "type": "response.web_search_call.searching",
                        "sequence_number": next_seq(&mut self.seq),
                        "output_index": idx,
                        "item_id": ws_id,
                    }),
                )
                .await;
                (idx, ws_id, outcome_url, pattern)
            };
        let done_item = ResponseOutputItem::WebSearchCall {
            id: ws_id.clone(),
            status: done_status.to_owned(),
            action: Some(build_openai_web_fetch_action(url, resolved_pat)),
        };
        if done_status == "completed" {
            let _ = send_sse_frame(
                tx,
                "response.web_search_call.completed",
                &json!({
                    "type": "response.web_search_call.completed",
                    "sequence_number": next_seq(&mut self.seq),
                    "output_index": idx,
                    "item_id": ws_id,
                }),
            )
            .await;
        }
        let _ = send_sse_frame(
            tx,
            "response.output_item.done",
            &json!({
                "type": "response.output_item.done",
                "sequence_number": next_seq(&mut self.seq),
                "output_index": idx,
                "item": &done_item,
            }),
        )
        .await;
        self.finalized_items.push(done_item);
    }
}
