-- Keep the connection chosen at deployment as part of the stamped revision.
-- Append a recipe version so existing manifests and audit records are intact.
set local lock_timeout = '5s';
select set_config('fluidbox.bypass', 'system_worker', true);

insert into recipe_versions (id, tenant_id, recipe_id, version, definition, params_schema, changelog, author)
select gen_random_uuid(), tenant_id, recipe_id, 2,
       jsonb_set(
           definition,
           '{agents,0,connection_requirements,0,organization_connection_id}',
           to_jsonb('$param:tickets_connection.id'::text)
       ),
       params_schema, 'Keep the selected organization MCP connection through dispatch.', 'seed'
  from recipe_versions
 where recipe_id = '5eed0001-0000-4000-8000-000000000004'
   and tenant_id is null and version = 1;

create index recipe_instance_objects_agent_lookup_idx
    on recipe_instance_objects (tenant_id, object_id)
    where kind = 'agent';
