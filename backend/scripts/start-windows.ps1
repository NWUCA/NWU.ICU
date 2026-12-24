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
    param([string]$Candidate, [bool]$HasLocalConfig)

    # Git leaves untracked data in the original checkout.
    $mounts = @{
        '/app/media' = 'media'
        '/app/data' = 'data'
        '/resource-storage' = 'resource-storage'
    }
    $legacy = @($mounts.Keys | Where-Object {
        Test-Path -LiteralPath (Join-Path $workspaceRoot $mounts[$_]) -PathType Container
    })
    $oldConfig = (Test-Path -LiteralPath (Join-Path $workspaceRoot '.env')) -or
        (Test-Path -LiteralPath (Join-Path $workspaceRoot '.env.windows'))
    if (($legacy.Count -or $oldConfig) -and !$HasLocalConfig) {
        throw 'Legacy backend files found. Configure backend/.env.windows or backend/.env before starting. See docs/development.md in the repository root.'
    }
    if ($ConfirmMigratedStorage) { return }

    # Resolve the same environment and project that up will use, including shell overrides.
    # Keep credentials out of both the console and the Docker inspection results.
    $previousEnv = $env:ENV_FILE
    $composeArgs = @('--env-file', $Candidate, '-f', (Join-Path $backendRoot 'docker-compose.yaml'))
    try {
        $env:ENV_FILE = $Candidate
        $json = docker compose @composeArgs config --format json
        if ($LASTEXITCODE -ne 0) { throw 'Cannot verify the development mounts. Check the backend environment.' }
        $config = $json | ConvertFrom-Json -AsHashtable
        $containers = @(docker compose @composeArgs ps --all --quiet web)
        if ($LASTEXITCODE -ne 0) { throw 'Cannot verify existing development containers.' }
    }
    finally {
        $env:ENV_FILE = $previousEnv
    }

    $planned = @{}
    foreach ($target in $mounts.Keys) {
        $volume = $config.services.web.volumes | Where-Object { $_.target -eq $target }
        if ($volume.type -ne 'bind' -or !$volume.source) {
            throw "Cannot verify the development mount for $target."
        }
        $planned[$target] = [IO.Path]::GetFullPath($volume.source).TrimEnd('\', '/')
        if ($target -in $legacy -and $planned[$target] -ne (Join-Path $workspaceRoot $mounts[$target])) {
            throw "Legacy storage found for $target. Reuse its absolute host path or verify the migration before using -ConfirmMigratedStorage. See docs/development.md in the repository root."
        }
    }

    # A new checkout may share an engine and database with a different checkout.
    foreach ($id in $containers) {
        $json = docker inspect --type container --format '{{json .Mounts}}' $id
        if ($LASTEXITCODE -ne 0) { throw 'Cannot verify existing development mounts.' }
        $existing = $json | ConvertFrom-Json -AsHashtable
        foreach ($target in $mounts.Keys) {
            $actual = $existing | Where-Object { $_.Destination -eq $target }
            $source = $actual.Source
            if ($IsWindows -and $source -match '^/(?:run/desktop/mnt/host|host_mnt)/([a-z])/(.*)$') {
                $source = "$($Matches[1]):\$($Matches[2])"
            }
            if ($actual.Type -ne 'bind' -or !$source -or
                [IO.Path]::GetFullPath($source).TrimEnd('\', '/') -ne $planned[$target]) {
                throw "Legacy container uses different storage for $target. Check the existing mounts before using -ConfirmMigratedStorage. See docs/development.md in the repository root."
            }
        }
    }
    if (!$containers.Count) {
        $database = $config.volumes.pgdata.name
        if (!$database) { throw 'Cannot verify the development database volume.' }
        $volumes = @(docker volume ls --quiet --filter "name=$database")
        if ($LASTEXITCODE -ne 0) { throw 'Cannot verify existing development volumes.' }
        if ($database -cin $volumes) {
            throw 'Legacy database volume found without a web container. Check storage before using -ConfirmMigratedStorage. See docs/development.md in the repository root.'
        }
    }
    if ($oldConfig -and !$legacy.Count) {
        Write-Warning 'Legacy configuration found. Verify the database and storage settings in the backend environment.'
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

# Prepare the final values privately. Do not overwrite either checkout's configuration on failure.
$selected = @($backendEnv, $existingEnv) | Where-Object {
    Test-Path -LiteralPath $_ -PathType Leaf
} | Select-Object -First 1
$preview = (New-TemporaryFile).FullName
try {
    $source = if ($selected) { $selected } else { Join-Path $backendRoot '.env.windows.example' }
    [IO.File]::WriteAllBytes($preview, [IO.File]::ReadAllBytes($source))
    Set-EnvValue -Path $preview -Name 'ENV_FILE' -Value '.env.windows'
    Set-EnvValue -Path $preview -Name 'DEBUG' -Value 'True'
    Set-EnvDefault -Path $preview -Name 'BACKEND_PORT' -Value '18000'
    Set-EnvValue -Path $preview -Name 'SECURE_SSL_REDIRECT' -Value 'False'
    Set-EnvValue -Path $preview -Name 'TRUST_X_FORWARDED_PROTO' -Value 'False'
    Set-EnvValue -Path $preview -Name 'SECURE_HSTS_SECONDS' -Value '0'
    Set-EnvValue -Path $preview -Name 'FRONTEND_URL' -Value 'http://localhost:5173'
    Set-EnvValue -Path $preview -Name 'CSRF_TRUSTED_ORIGINS' -Value 'http://localhost:5173,http://127.0.0.1:5173'
    Set-EnvDefault -Path $preview -Name 'DB_HOST' -Value 'db'
    Set-EnvDefault -Path $preview -Name 'DB_PORT' -Value '5432'
    Set-EnvDefault -Path $preview -Name 'MEDIA_STORAGE_HOST_PATH' -Value './media'
    Set-EnvDefault -Path $preview -Name 'RESOURCE_INDEX_HOST_PATH' -Value './data'
    Set-EnvDefault -Path $preview -Name 'RESOURCE_STORAGE_HOST_PATH' -Value './resource-storage'
    Set-EnvDefault -Path $preview -Name 'RESOURCE_STORAGE_ROOT' -Value '/resource-storage'

    Assert-DevelopmentStorage -Candidate $preview -HasLocalConfig ([bool]$selected)
    [IO.File]::WriteAllBytes($backendEnv, [IO.File]::ReadAllBytes($preview))
}
finally {
    Remove-Item -LiteralPath $preview
}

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

Write-Host 'Backend is running. Use docker compose --env-file .env.windows port web 8000 to check its local address.'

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
