param(
    [switch]$SkipFrontend,
    [switch]$ConfirmMigratedStorage
)

$ErrorActionPreference = 'Stop'

$backendRoot = Split-Path -Parent $PSScriptRoot
$workspaceRoot = Split-Path -Parent $backendRoot
$frontendRoot = Join-Path $workspaceRoot 'frontend'
$backendEnv = Join-Path $backendRoot '.env.windows'
$existingEnv = Join-Path $backendRoot '.env'
$frontendEnv = Join-Path $frontendRoot '.env.windows.local'

function Assert-DevelopmentStorage {
    # Git moves tracked code, but leaves local configuration and bind mounts at the old root.
    $mounts = @{
        '/app/media' = 'media'
        '/app/data' = 'data'
        '/resource-storage' = 'resource-storage'
    }
    $legacy = @($mounts.Keys | Where-Object {
        Test-Path -LiteralPath (Join-Path $workspaceRoot $mounts[$_]) -PathType Container
    })
    if (!$legacy.Count -and !(Test-Path -LiteralPath (Join-Path $workspaceRoot '.env')) -and
        !(Test-Path -LiteralPath (Join-Path $workspaceRoot '.env.windows'))) {
        return
    }

    $selected = if (Test-Path -LiteralPath $backendEnv -PathType Leaf) { $backendEnv } else { $existingEnv }
    if (!(Test-Path -LiteralPath $selected -PathType Leaf)) {
        throw 'Legacy backend files found. Configure backend/.env.windows or backend/.env before starting. See README.md.'
    }
    if ($ConfirmMigratedStorage) { return }
    if (!$legacy.Count) {
        Write-Warning 'Legacy configuration found. Verify the database and storage settings in the backend environment.'
        return
    }

    # Let Compose resolve quoting, interpolation and shell overrides. Never print the resolved configuration.
    $previousEnv = $env:ENV_FILE
    try {
        $env:ENV_FILE = $selected
        $compose = Join-Path $backendRoot 'docker-compose.yaml'
        $config = docker compose --env-file $selected -f $compose config --format json
        if ($LASTEXITCODE -ne 0) { throw 'Cannot verify the development mounts. Check the backend environment.' }
        $volumes = ($config | ConvertFrom-Json -AsHashtable).services.web.volumes
    }
    finally {
        $env:ENV_FILE = $previousEnv
    }
    foreach ($target in $legacy) {
        $expected = Join-Path $workspaceRoot $mounts[$target]
        $mount = $volumes | Where-Object { $_.target -eq $target }
        if ($mount.type -ne 'bind' -or !$mount.source -or
            [System.IO.Path]::GetFullPath($mount.source).TrimEnd('\', '/') -ne $expected) {
            throw "Legacy storage found for $target. Reuse its absolute host path or verify the migration before using -ConfirmMigratedStorage. See README.md."
        }
    }
}

Assert-DevelopmentStorage

if (-not (Test-Path -LiteralPath $backendEnv)) {
    if (Test-Path -LiteralPath $existingEnv) {
        Copy-Item -LiteralPath $existingEnv -Destination $backendEnv
        Write-Host 'Created backend/.env.windows from the existing environment to preserve database credentials and mounts.'
    }
    else {
        Copy-Item -LiteralPath (Join-Path $backendRoot '.env.windows.example') -Destination $backendEnv
        Write-Host 'Created backend/.env.windows from the safe local template.'
    }
}

function Set-EnvValue {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$Value
    )

    $pattern = '^\s*(?:export\s+)?' + [regex]::Escape($Name) + '\s*='
    $found = $false
    [string[]]$updatedLines = foreach ($line in (Get-Content -LiteralPath $Path)) {
        if ($line -match $pattern) {
            $found = $true
            "$Name=$Value"
        }
        else {
            $line
        }
    }
    if (-not $found) {
        $updatedLines += "$Name=$Value"
    }
    [System.IO.File]::WriteAllLines(
        $Path,
        [string[]]$updatedLines,
        [System.Text.UTF8Encoding]::new($false)
    )
}

function Set-EnvDefault {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$Value
    )

    $pattern = '^\s*(?:export\s+)?' + [regex]::Escape($Name) + '\s*='
    if (-not (Select-String -LiteralPath $Path -Pattern $pattern -Quiet)) {
        Set-EnvValue -Path $Path -Name $Name -Value $Value
    }
}

Set-EnvValue -Path $backendEnv -Name 'ENV_FILE' -Value '.env.windows'
Set-EnvValue -Path $backendEnv -Name 'DEBUG' -Value 'True'
Set-EnvValue -Path $backendEnv -Name 'DISABLE_FILE_UPLOAD_CHMOD' -Value 'True'
Set-EnvValue -Path $backendEnv -Name 'SECURE_SSL_REDIRECT' -Value 'False'
Set-EnvValue -Path $backendEnv -Name 'TRUST_X_FORWARDED_PROTO' -Value 'False'
Set-EnvValue -Path $backendEnv -Name 'SECURE_HSTS_SECONDS' -Value '0'
Set-EnvValue -Path $backendEnv -Name 'FRONTEND_URL' -Value 'http://localhost:5173'
Set-EnvValue -Path $backendEnv -Name 'CSRF_TRUSTED_ORIGINS' -Value 'http://localhost:5173,http://127.0.0.1:5173'
Set-EnvDefault -Path $backendEnv -Name 'DB_HOST' -Value 'db'
Set-EnvDefault -Path $backendEnv -Name 'DB_PORT' -Value '5432'
Set-EnvDefault -Path $backendEnv -Name 'MEDIA_STORAGE_HOST_PATH' -Value './media'
Set-EnvDefault -Path $backendEnv -Name 'RESOURCE_INDEX_HOST_PATH' -Value './data'
Set-EnvDefault -Path $backendEnv -Name 'RESOURCE_STORAGE_HOST_PATH' -Value './resource-storage'
Set-EnvDefault -Path $backendEnv -Name 'RESOURCE_STORAGE_ROOT' -Value '/resource-storage'

if (-not (Test-Path -LiteralPath $frontendRoot)) {
    throw "Frontend directory not found at $frontendRoot"
}

if (-not (Test-Path -LiteralPath $frontendEnv)) {
    Copy-Item -LiteralPath (Join-Path $frontendRoot '.env.windows.example') -Destination $frontendEnv
    Write-Host 'Created frontend/.env.windows.local.'
}

New-Item -ItemType Directory -Force -Path (Join-Path $backendRoot 'media') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $backendRoot 'data') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $backendRoot 'resource-storage') | Out-Null

Push-Location $backendRoot
try {
    $env:ENV_FILE = '.env.windows'
    docker compose --env-file .env.windows -f docker-compose.yaml up --build -d
    if ($LASTEXITCODE -ne 0) { throw 'Backend Docker Compose startup failed.' }
}
finally {
    Remove-Item Env:ENV_FILE -ErrorAction SilentlyContinue
    Pop-Location
}

Write-Host 'Backend is running at http://127.0.0.1:8000.'

if (-not $SkipFrontend) {
    Push-Location $frontendRoot
    try {
        corepack pnpm install --frozen-lockfile
        if ($LASTEXITCODE -ne 0) { throw 'Frontend dependency installation failed.' }
        Write-Host 'Starting Vite at http://localhost:5173. Press Ctrl+C to stop Vite.'
        corepack pnpm dev --mode windows
    }
    finally {
        Pop-Location
    }
}
