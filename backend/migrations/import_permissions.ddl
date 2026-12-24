-- Run once, before retiring the source account/group membership tables.
-- Only unambiguous application permissions can be mapped.
WITH granted AS (
    SELECT user_id,permission_id FROM user_user_user_permissions
    UNION
    SELECT users.user_id,grants.permission_id
    FROM user_user_groups users JOIN auth_group_permissions grants USING (group_id)
), codes(code,permission) AS (
    VALUES
        ('moderate_reports','guestbook.moderate_reports'),
        ('publish_announcements','guestbook.publish_announcements'),
        ('review_resource_uploads','common.review_resource_uploads'),
        ('manage_resource_files','common.manage_resource_files'),
        ('change_telegramnotificationsettings','management_panel.change_telegramnotificationsettings')
)
INSERT INTO nwu_permissions(user_id,permission)
SELECT g.user_id,c.permission
FROM granted g
JOIN auth_permission p ON p.id=g.permission_id
JOIN django_content_type t ON t.id=p.content_type_id
JOIN codes c ON p.codename=c.code AND t.app_label||'.'||p.codename=c.permission
ON CONFLICT DO NOTHING;
