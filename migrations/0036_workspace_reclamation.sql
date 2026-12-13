-- A session cascade must leave deletion receipts behind even when the
-- storage backend is offline. No payload, filename or backend URL here.
create table workspace_reclamation (
    object_id uuid primary key,
    tenant_id uuid not null,
    due_at timestamptz not null
);
create index workspace_reclamation_due on workspace_reclamation(due_at);
alter table workspace_reclamation enable row level security;
alter table workspace_reclamation force row level security;
create policy tenant_isolation on workspace_reclamation for all using (
    tenant_id::text=current_setting('fluidbox.tenant_id',true)
    or current_setting('fluidbox.bypass',true)='system_worker');
do $$
declare r text := coalesce(nullif(current_setting('fluidbox.runtime_role',true),''),'fluidbox_runtime');
begin
    if exists (select 1 from pg_roles where rolname=r) then
        execute format('grant select,insert,update,delete on workspace_reclamation to %I',r);
    end if;
end $$;
create function queue_workspace_reclamation() returns trigger language plpgsql as $$
begin
    insert into workspace_reclamation(object_id,tenant_id,due_at)
    values (old.object_id,old.tenant_id,case when old.verified then now()
        else greatest(now(),old.created_at+interval '1 hour') end) on conflict do nothing;
    return old;
end $$;
create trigger workspace_reclaim after delete on workspace_blocks
    for each row execute function queue_workspace_reclamation();
