export const resourcePageUrl = (path: string) => '/disk' + path.replace(/\/+$/, '').split('/').map(encodeURIComponent).join('/')
