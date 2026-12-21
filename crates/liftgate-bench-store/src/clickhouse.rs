//! HTTP only. Query parameters are fixed or typed; credentials never appear in URLs.
use super::{Error, MAX_DOCUMENT, Result, Run, Summary, Trace, Uuid};
use liftgate_bench_search::{self as search, Document, Hit, Query, Scope};
use liftgate_http_transport::{DefaultHttpTransport, HttpRequestSpec};
use serde::{Serialize, de::DeserializeOwned};
use std::time::Duration;
use url::{Host, Url};

pub(super) struct ClickHouse {
    endpoint: String,
    headers: Vec<(String, String)>,
}

const RUNS: &str = "CREATE TABLE IF NOT EXISTS bench_runs (
    id UUID, revision UInt64, created_ms UInt64, state LowCardinality(String),
    summary String, payload String CODEC(ZSTD),
    documents Array(String) CODEC(ZSTD), hits Array(String) CODEC(ZSTD),
    lookup String ALIAS arrayStringConcat(documents, ' '),
    INDEX bench_terms lookup TYPE text(tokenizer=ngrams(2))
) ENGINE = ReplacingMergeTree(revision) ORDER BY id";
const TRACES: &str = "CREATE TABLE IF NOT EXISTS bench_traces (
    id UUID, ordinal UInt32, task LowCardinality(String), model String,
    harness LowCardinality(String), side LowCardinality(String), payload String CODEC(ZSTD),
    documents Array(String) CODEC(ZSTD), hits Array(String) CODEC(ZSTD),
    lookup String ALIAS arrayStringConcat(documents, ' '),
    INDEX bench_trace_terms lookup TYPE text(tokenizer=ngrams(2))
) ENGINE = ReplacingMergeTree ORDER BY (id, ordinal)";
// Read the matching score and report revision atomically, even before background merges.
const SCORES: &str = "CREATE VIEW IF NOT EXISTS bench_scores AS
    SELECT id, revision, JSONExtractString(row, 'cohort') AS cohort,
        JSONExtractString(row, 'task') AS task, JSONExtractString(row, 'model') AS model,
        JSONExtractString(row, 'harness') AS harness, JSONExtractString(row, 'client') AS client,
        JSONExtractString(row, 'effort') AS effort,
        JSONExtract(row, 'off', 'Nullable(Float64)') AS direct_score,
        JSONExtract(row, 'on', 'Nullable(Float64)') AS codemode_score,
        JSONExtractString(row, 'reason') AS exclusion
    FROM (SELECT id, revision, arrayJoin(JSONExtractArrayRaw(payload, 'scores')) AS row FROM bench_runs FINAL)";

// Add a view without replacing existing user views. Revisions written before
// capability scoring have no rubric or cost columns in the underlying JSON.
const CAPABILITIES: &str = "CREATE VIEW IF NOT EXISTS bench_capabilities AS
    SELECT id, revision, JSONExtractString(row, 'cohort') AS cohort,
        JSONExtractString(row, 'task') AS task, JSONExtractString(row, 'category') AS category,
        JSONExtractString(row, 'model') AS model, JSONExtractString(row, 'harness') AS harness,
        JSONExtractString(row, 'client') AS client, JSONExtractString(row, 'effort') AS effort,
        JSONExtract(row, 'offCapability', 'total', 'Nullable(UInt8)') AS direct_score,
        JSONExtract(row, 'onCapability', 'total', 'Nullable(UInt8)') AS codemode_score,
        JSONExtract(row, 'offCapability', 'points', 'Array(UInt8)') AS direct_points,
        JSONExtract(row, 'onCapability', 'points', 'Array(UInt8)') AS codemode_points,
        JSONExtract(row, 'offCost', 'usd', 'Nullable(Float64)') AS direct_usd,
        JSONExtract(row, 'onCost', 'usd', 'Nullable(Float64)') AS codemode_usd,
        JSONExtractString(row, 'offCost', 'source') AS direct_source,
        JSONExtractString(row, 'onCost', 'source') AS codemode_source
    FROM (SELECT id, revision, arrayJoin(JSONExtractArrayRaw(payload, 'scores')) AS row FROM bench_runs FINAL)";

const ATTEMPTS: &str = "CREATE VIEW IF NOT EXISTS bench_attempts AS
    SELECT id, revision,
        JSONExtractString(batch, 'id') AS cohort,
        JSONExtractString(batch, 'mode') AS mode,
        JSONExtractString(pair, 'task') AS task,
        JSONExtractString(pair, 'model') AS model,
        JSONExtractString(pair, 'harness') AS harness,
        JSONExtractString(pair, 'client') AS client,
        JSONExtractString(pair, 'effort') AS effort,
        side,
        JSONExtractString(arm, 'status') AS status,
        JSONExtractString(arm, 'checks') AS checks,
        JSONExtractFloat(arm, 'seconds') AS seconds,
        JSONExtract(arm, 'tokens', 'Nullable(UInt64)') AS tokens,
        JSONExtract(arm, 'net', 'Nullable(UInt64)') AS net,
        JSONExtract(arm, 'traceOrdinal', 'Nullable(UInt32)') AS trace_ordinal
    FROM (
        SELECT id, revision, batch, pair, arrayJoin(['off', 'on']) AS side,
            JSONExtractRaw(pair, side) AS arm
        FROM (
            SELECT id, revision, batch, arrayJoin(JSONExtractArrayRaw(batch, 'pairs')) AS pair
            FROM (
                SELECT id, revision, arrayJoin(JSONExtractArrayRaw(payload, 'report', 'cohorts')) AS batch
                FROM bench_runs FINAL
            )
        )
    ) WHERE arm != ''";

impl ClickHouse {
    pub fn client(raw: &str, database: &str, user: &str, password: Option<&str>) -> Result<Self> {
        let mut url = Url::parse(raw).map_err(|_| Error::Config)?;
        let local = match url.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || !(url.scheme() == "https" || local && url.scheme() == "http")
            || database.is_empty()
            || !database
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || user.is_empty()
            || user.chars().any(char::is_control)
        {
            return Err(Error::Config);
        }
        url.query_pairs_mut()
            .append_pair("database", database)
            .append_pair("wait_end_of_query", "1");
        let mut headers = vec![
            ("X-ClickHouse-User".into(), user.into()),
            ("Content-Type".into(), "text/plain; charset=utf-8".into()),
        ];
        if let Some(password) = password {
            if password.is_empty() || password.chars().any(char::is_control) {
                return Err(Error::Config);
            }
            headers.push(("X-ClickHouse-Key".into(), password.into()));
        }
        Ok(Self {
            endpoint: url.into(),
            headers,
        })
    }

    pub async fn probe(&self) -> Result<()> {
        let answer = self.query(b"SELECT 1 FORMAT TabSeparated".to_vec()).await?;
        if answer != b"1\n" {
            return Err(Error::UnexpectedReply);
        }
        Ok(())
    }
    pub async fn initialize(&self, capture: bool) -> Result<()> {
        self.probe().await?;
        for query in [RUNS, SCORES, ATTEMPTS, CAPABILITIES] {
            self.query(query.as_bytes().to_vec()).await?;
        }
        if capture {
            self.query(TRACES.as_bytes().to_vec()).await?;
        }
        Ok(())
    }

    async fn query(&self, sql: Vec<u8>) -> Result<Vec<u8>> {
        let mut reply = DefaultHttpTransport
            .open_byte_stream(HttpRequestSpec {
                method: "POST",
                url: self.endpoint.clone(),
                body: Some(sql.into()),
                headers: self.headers.clone(),
                proxy: None,
                force_direct_proxy: true,
                connect_timeout: Duration::from_secs(5),
                total_timeout: Duration::from_secs(30),
            })
            .await?;
        if reply.status != 200 {
            return Err(Error::Status(reply.status));
        }
        let mut body = Vec::new();
        while let Some(chunk) = reply.chunks_rx.recv().await {
            let chunk = chunk?;
            if body.len().saturating_add(chunk.len()) > MAX_DOCUMENT + 1 {
                return Err(Error::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
    async fn insert(&self, table: &'static str, row: &impl Serialize) -> Result<()> {
        let mut body = format!("INSERT INTO {table} FORMAT JSONEachRow\n").into_bytes();
        serde_json::to_writer(&mut body, row)?;
        self.query(body).await?;
        Ok(())
    }

    pub async fn save(&self, run: &Run, payload: String) -> Result<()> {
        let summary = &run.summary;
        #[derive(Serialize)]
        struct Row {
            id: Uuid,
            revision: u64,
            created_ms: u64,
            state: liftgate_bench_core::State,
            summary: String,
            payload: String,
            #[serde(flatten)]
            index: SearchColumns,
        }
        self.insert(
            "bench_runs",
            &Row {
                id: summary.id,
                revision: summary.revision,
                created_ms: summary.created_ms,
                state: summary.state,
                summary: serde_json::to_string(summary)?,
                payload,
                index: SearchColumns::new(search::pairs(Some(summary.id), &run.report))?,
            },
        )
        .await
    }
    pub async fn capture(&self, id: Uuid, trace: &Trace, payload: String) -> Result<()> {
        #[derive(Serialize)]
        struct Row<'a> {
            id: Uuid,
            ordinal: u32,
            task: &'a str,
            model: &'a str,
            harness: &'a str,
            side: liftgate_bench_core::Side,
            payload: String,
            #[serde(flatten)]
            index: SearchColumns,
        }
        self.insert(
            "bench_traces",
            &Row {
                id,
                ordinal: trace.ordinal,
                task: &trace.entry.task,
                model: &trace.entry.model,
                harness: &trace.entry.harness,
                side: trace.side,
                payload,
                index: SearchColumns::new([search::trace(id, trace)])?,
            },
        )
        .await
    }
    pub async fn get<T: DeserializeOwned>(
        &self,
        id: Uuid,
        ordinal: Option<u32>,
    ) -> Result<Option<T>> {
        let from = match ordinal {
            None => format!("bench_runs FINAL WHERE id='{id}'"),
            Some(n) => format!("bench_traces FINAL WHERE id='{id}' AND ordinal={n}"),
        };
        let body = self
            .query(
                format!("SELECT payload FROM {from} LIMIT 1 FORMAT TabSeparatedRaw").into_bytes(),
            )
            .await?;
        if body.is_empty() {
            Ok(None)
        } else {
            Ok(Some(serde_json::from_slice(&body)?))
        }
    }
    pub async fn list(&self, limit: usize, offset: usize) -> Result<Vec<Summary>> {
        let query = format!(
            "SELECT summary FROM bench_runs FINAL ORDER BY created_ms DESC, id DESC LIMIT {limit} OFFSET {offset} FORMAT TabSeparatedRaw"
        );
        let bytes = self.query(query.into_bytes()).await?;
        serde_json::Deserializer::from_slice(&bytes)
            .into_iter()
            .map(|row| Ok(row?))
            .collect()
    }
}

// Write search projections in the same versioned row as the source data.
// Queries never have to unpack the full run or trace payload.
#[derive(Serialize, Default)]
struct SearchColumns {
    documents: Vec<String>,
    hits: Vec<String>,
}
impl SearchColumns {
    fn new(docs: impl IntoIterator<Item = Document>) -> Result<Self> {
        let mut cols = Self::default();
        for doc in docs {
            cols.documents.push(doc.text);
            cols.hits.push(serde_json::to_string(&doc.hit)?);
        }
        Ok(cols)
    }
}

// Restrict interpolated data to hexadecimal bytes. Field names are static and
// pagination is typed. ClickHouse folds unhex to a constant for the text index.
fn literal(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("unhex('");
    for b in text.bytes() {
        write!(out, "{b:02x}").expect("writing to a String cannot fail");
    }
    out.push_str("')");
    out
}
impl ClickHouse {
    pub async fn search(&self, q: &Query) -> Result<Vec<Hit>> {
        let (table, sort, order) = if q.scope() == Scope::Traces {
            ("bench_traces", "ordinal", "id DESC, ordinal")
        } else {
            ("bench_runs", "created_ms", "created_ms DESC, id DESC")
        };
        let mut pre = q
            .run_id()
            .map_or_else(|| "1".to_owned(), |id| format!("id='{id}'"));
        let mut exact = String::from("1");
        for (key, value) in q.fields() {
            exact.push_str(&format!(
                " AND JSONExtractString(hit, '{key}')={}",
                literal(value)
            ));
            prefilter(&mut pre, &value.to_lowercase());
        }
        for term in q.terms() {
            exact.push_str(&format!(" AND position(doc, {}) > 0", literal(term)));
            prefilter(&mut pre, term);
        }
        // The index skips entire runs. Recheck after expansion so all terms must
        // occur in the very same pair, including with mixed model/harness runs.
        let sql = format!(
            "SELECT hit FROM (
                SELECT id, {sort}, documents, hits FROM {table} FINAL WHERE {pre}
             ) ARRAY JOIN documents AS doc, hits AS hit, arrayEnumerate(hits) AS i
             WHERE {exact} ORDER BY {order}, i LIMIT {} OFFSET {} FORMAT TabSeparatedRaw",
            q.limit(),
            q.offset()
        );
        let bytes = self.query(sql.into_bytes()).await?;
        serde_json::Deserializer::from_slice(&bytes)
            .into_iter()
            .map(|row| Ok(row?))
            .collect()
    }
}
fn prefilter(where_clause: &mut String, term: &str) {
    if term.chars().nth(1).is_some() {
        where_clause.push_str(&format!(" AND hasAllTokens(lookup,{})", literal(term)));
    }
}
