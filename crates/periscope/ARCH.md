# periscope crate: module map (lib.rs; main.rs is a placeholder)

All modules have unit tests (`cargo test -p periscope`, 55 pass).

- util: iso_from_unix, unix_now, iso_now, random_id(bytes), ct_eq(a,b), mem_available_bytes, self_rss_bytes
- safety: enum Policy; enum Write; Refusal(String); sensitive_reason(&Node) -> Option<&str>; check_write(Policy, Write, &Node) -> Result<(), Refusal>
- capacity: Candidate{id,idle_secs,has_viewer,same_engine,cost}; Decision; free_memory(limit,engine_rss,host_avail); estimate_cost(measured,engine_rss,contexts); decide(free,cost,&[Candidate]) -> Decision
- handoff: Handoff{new,ready,takeover,handback,request(reason),close}; State; Invalid; Blocklist{block,is_blocked,observe}; is_sensitive_reason; origin_path; WITHHELD_NOTICE; complete_handback(reason,url_before,url_after,&mut Blocklist) -> Readback
- profiles: ProfileStore{new(dir, Option<key>),with_identity,is_configured,save(name,&StorageState),load,list,delete} (age-encrypted); generate_key() -> String; valid_name; ProfileError; ProfileInfo
- auth: Auth{new(owner,agent),from_env,authenticate(Option<&str>) -> Result<Tier,AuthError>}; Tier::may_open(Policy, has_profile); agent_name(header)
- audit: AuditLog{in_memory,persisted(dir,session),record(actor,tool,summary,outcome)}; Entry; summarize_type; summarize_fill
- registry: Engine{name,parse,tier,protocol,can_host_input}; ALL; Tier; Driver; EngineConfig; EngineInfo; Registry{from_env,from_vars,config,available,infos(&CostBook),auto_order(Driver)}; CostBook{in_memory,load,get,measure,record}
- escalation: snapshot_looks_empty(&Snapshot); detect_break(&Signals); decide(engine,pinned,Trigger,break_reason,&[(Engine,Decision)]) -> Plan
- fetch: wrap_untrusted, OPEN_TAG/CLOSE_TAG, Item, parse_html(html,&Url), render(url,title,&[Item]), FetchError, FetchPage{new,goto,click,back} (no-JS engine)
- driver_seam: traits PageDriver, ContextHost (over periscope-driver); GuardError; guarded_type/select/click(page, Policy, ref, ..), guarded_fill(page, Policy, &[(String,String)])

Not yet built: MCP server, HTTP/WS routes, session manager, main.rs wiring.
Dev build on devbox needs a cc wrapper stripping --target= (zig cc) and an `ar` shim.

## Control plane
- `manager.rs`: sessions, capacity, escalation, handoff; talks to engines only through `Connector`/`ContextHost`/`PageDriver` (`adapter.rs` binds them to `periscope-driver`; fetch tier uses `snapshot_text`, text only).
- `routes.rs`: REST + `/live` WebSocket. Every `/api/*` call needs a Bearer token (owner or agent) even though the contract says lab auth only; takeover, handback, profiles and close-with-save are owner-only. WS input is honoured only while the person drives.
- `tests/api.rs`: the above through a fake driver.
