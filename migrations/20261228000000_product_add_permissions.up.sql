INSERT INTO permissions (id, resource, action, description)
VALUES
    ('00000000-0000-0000-0000-000000000201', 'products', 'list', 'List products'),
    ('00000000-0000-0000-0000-000000000202', 'products', 'view', 'View a product'),
    ('00000000-0000-0000-0000-000000000203', 'products', 'create', 'Create a product'),
    ('00000000-0000-0000-0000-000000000204', 'products', 'update', 'Update a product'),
    ('00000000-0000-0000-0000-000000000205', 'products', 'delete', 'Delete a product');

INSERT INTO role_permissions (role_id, permission_id)
SELECT '00000000-0000-0000-0000-000000000002', id
FROM permissions
WHERE resource = 'products'
  AND action IN ('list', 'view', 'create', 'update', 'delete')
ON CONFLICT DO NOTHING;
