// Match Vue Router's case-insensitive namespace even before the initial route
// resolves and in callbacks that only receive a pathname.
export const isManagementPath = (path: string) => /^\/manage(?:\/|$)/i.test(path)

export const managementNavigationNeedsReload = (currentPath: string, destinationPath: string) => (
  isManagementPath(destinationPath) && !isManagementPath(currentPath)
)
