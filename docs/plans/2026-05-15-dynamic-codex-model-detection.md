# Dynamic Codex Model Detection Plan

## Objetivo

Hacer que el servidor detecte automaticamente los modelos reales disponibles en Codex, en lugar de mantener una lista hardcodeada y antigua.

El usuario no deberia depender de que el frontend conozca `gpt-5.5` u otros modelos nuevos. El backend debe leer la configuracion local de Codex y devolver al frontend el modelo actual y el catalogo disponible.

## Contexto Local Verificado

En Windows, Codex puede estar instalado como wrapper de Node, por ejemplo:

```txt
C:\nvm4w\nodejs\codex.ps1
C:\nvm4w\nodejs\node_modules\@openai\codex
```

Esa ubicacion sirve para detectar que Codex esta instalado, pero no es la fuente correcta para los modelos.

La fuente correcta esta en el home del usuario:

```txt
%USERPROFILE%\.codex\config.toml
%USERPROFILE%\.codex\models_cache.json
```

Ejemplo real de `config.toml`:

```toml
model = "gpt-5.5"
model_reasoning_effort = "high"
```

Ejemplo real de `models_cache.json`:

```json
{
  "models": [
    {
      "slug": "gpt-5.5",
      "display_name": "GPT-5.5",
      "description": "Frontier model for complex coding, research, and real-world work.",
      "visibility": "list",
      "priority": 0,
      "supported_reasoning_levels": [...]
    }
  ]
}
```

## Decision de Diseño

El servidor debe usar esta prioridad:

1. Detectar si Codex esta instalado en PATH.
2. Leer `~/.codex/config.toml` para obtener el modelo preferido actual.
3. Leer `~/.codex/models_cache.json` para obtener el catalogo real de modelos.
4. Ordenar el catalogo poniendo primero el modelo configurado en `config.toml`.
5. Si no se puede leer el cache, usar fallback hardcoded actualizado.

## Archivos a Modificar

```txt
packages/server-rs/src/services/agent_detection_service.rs
packages/server-rs/Cargo.toml
```

Opcional si se quiere aislar la logica:

```txt
packages/server-rs/src/services/codex_model_service.rs
packages/server-rs/src/services/mod.rs
```

Recomendacion: empezar dentro de `agent_detection_service.rs` para mantener el cambio acotado. Extraer a otro servicio despues si crece.

## Dependencias

Para parsear `config.toml`, agregar:

```toml
toml = "0.8"
```

en:

```txt
packages/server-rs/Cargo.toml
```

Alternativa sin dependencia: parsear solo `model = "..."` con una funcion simple. Recomendacion inicial: usar parser TOML real para evitar errores con comentarios, espacios o formatos validos.

## Estructuras Nuevas

Agregar estructuras internas para leer el cache de Codex:

```rust
#[derive(Debug, Deserialize)]
struct CodexModelsCache {
    models: Vec<CodexCachedModel>,
}

#[derive(Debug, Deserialize)]
struct CodexCachedModel {
    slug: String,
    display_name: Option<String>,
    description: Option<String>,
    visibility: Option<String>,
    priority: Option<i64>,
    supported_in_api: Option<bool>,
}
```

Agregar estructura para leer config:

```rust
#[derive(Debug, Deserialize)]
struct CodexConfig {
    model: Option<String>,
}
```

## Funciones a Implementar

### 1. Resolver directorio Codex

```rust
fn codex_home_dir() -> Option<PathBuf> {
    dirs_home().map(|home| home.join(".codex"))
}
```

La funcion `dirs_home()` ya existe en `agent_detection_service.rs`.

### 2. Leer modelo configurado

```rust
fn read_codex_config_model() -> Option<String> {
    let path = codex_home_dir()?.join("config.toml");
    let text = std::fs::read_to_string(path).ok()?;
    let parsed: CodexConfig = toml::from_str(&text).ok()?;
    parsed.model.filter(|m| !m.trim().is_empty())
}
```

### 3. Leer cache de modelos

```rust
fn read_codex_models_cache() -> Vec<AgentModel> {
    let path = match codex_home_dir() {
        Some(dir) => dir.join("models_cache.json"),
        None => return vec![],
    };

    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return vec![],
    };

    let parsed: CodexModelsCache = match serde_json::from_str(&text) {
        Ok(parsed) => parsed,
        Err(_) => return vec![],
    };

    parsed.models
        .into_iter()
        .filter(|m| m.visibility.as_deref().unwrap_or("list") == "list")
        .map(|m| AgentModel {
            id: m.slug,
            name: m.display_name.unwrap_or_else(|| m.slug.clone()),
            description: m.description,
        })
        .collect()
}
```

Nota: este ejemplo mueve `m.slug`; ajustar ownership en implementacion real.

### 4. Ordenar modelos

```rust
fn order_codex_models(mut models: Vec<AgentModel>, preferred_model: Option<&str>) -> Vec<AgentModel> {
    if let Some(preferred) = preferred_model {
        models.sort_by_key(|m| if m.id == preferred { 0 } else { 1 });
    }
    models
}
```

Mejor version:

- ordenar por `priority` del cache,
- pero forzar el modelo de `config.toml` al inicio.

Para eso se puede mantener una estructura intermedia:

```rust
struct AgentModelWithPriority {
    model: AgentModel,
    priority: i64,
}
```

### 5. Fallback hardcoded actualizado

```rust
fn fallback_codex_models() -> Vec<AgentModel> {
    vec![
        AgentModel {
            id: "gpt-5.5".into(),
            name: "GPT-5.5".into(),
            description: Some("Latest Codex model from local/official catalog when available".into()),
        },
        AgentModel {
            id: "gpt-5.4".into(),
            name: "GPT-5.4".into(),
            description: Some("Affordable coding and professional work model".into()),
        },
        AgentModel {
            id: "gpt-5.4-mini".into(),
            name: "GPT-5.4 Mini".into(),
            description: Some("Fast, lower-cost coding model".into()),
        },
        AgentModel {
            id: "gpt-5.3-codex".into(),
            name: "GPT-5.3 Codex".into(),
            description: Some("Codex-optimized coding model".into()),
        },
    ]
}
```

## Integracion en `get_cli_configs()`

Cambiar el bloque actual de Codex:

```rust
models: vec![ ... ],
```

por:

```rust
models: detect_codex_models(),
```

Agregar:

```rust
fn detect_codex_models() -> Vec<AgentModel> {
    let preferred = read_codex_config_model();
    let cached = read_codex_models_cache();

    let models = if cached.is_empty() {
        fallback_codex_models()
    } else {
        cached
    };

    order_codex_models(models, preferred.as_deref())
}
```

## Consideracion Importante: Cache del Servidor

`detect_installed_agents()` cachea resultados durante 5 minutos:

```rust
const CACHE_TTL: Duration = Duration::from_secs(300);
```

Despues de cambiar `~/.codex/config.toml` o `models_cache.json`, el usuario podria no ver los cambios inmediatamente.

Opciones:

1. Mantener el TTL actual y documentarlo.
2. Reducir TTL para Codex.
3. Invalidar cache cuando se llama `PATCH /api/setup/settings`.
4. Agregar endpoint `POST /api/setup/agents/refresh`.

Recomendacion inicial:

- mantener TTL,
- usar `clear_agent_cache()` cuando se actualizan settings,
- mas adelante agregar refresh manual si hace falta.

## Validacion del Runner

El runner Codex ya pasa el modelo seleccionado:

```rust
if let Some(m) = model {
    args.push("-m".to_string());
    args.push(m.to_string());
}
```

Archivo:

```txt
packages/server-rs/src/agent/cli_runner.rs
```

No deberia requerir cambios para usar `gpt-5.5`.

Validacion manual:

```bash
codex exec -m gpt-5.5 --json --sandbox danger-full-access "Say hello"
```

## Tests Recomendados

Agregar tests unitarios para:

1. Parsear `config.toml` con:

```toml
model = "gpt-5.5"
```

Debe devolver:

```txt
gpt-5.5
```

2. Parsear `models_cache.json` con dos modelos:

```json
{
  "models": [
    { "slug": "gpt-5.5", "display_name": "GPT-5.5", "visibility": "list", "priority": 0 },
    { "slug": "hidden-model", "display_name": "Hidden", "visibility": "hidden", "priority": 1 }
  ]
}
```

Debe devolver solo:

```txt
gpt-5.5
```

3. Ordenar modelo preferido primero:

Input:

```txt
models = ["gpt-5.4", "gpt-5.5"]
preferred = "gpt-5.5"
```

Output:

```txt
["gpt-5.5", "gpt-5.4"]
```

4. Fallback si no existe cache:

Debe incluir:

```txt
gpt-5.5
```

como primer modelo.

## Validacion Manual End-to-End

1. Confirmar archivo local:

```powershell
Get-Content $env:USERPROFILE\.codex\config.toml
```

Debe tener:

```toml
model = "gpt-5.5"
```

2. Confirmar cache:

```powershell
Select-String -Path $env:USERPROFILE\.codex\models_cache.json -Pattern "gpt-5.5"
```

3. Levantar server.

4. Consultar:

```bash
curl http://localhost:<port>/api/setup/agents
```

5. Verificar que el agente Codex devuelve:

```json
{
  "id": "codex",
  "models": [
    {
      "id": "gpt-5.5",
      "name": "GPT-5.5"
    }
  ]
}
```

6. Crear una task o spec usando Codex.

7. Confirmar que el comando ejecutado por el runner incluye:

```txt
-m gpt-5.5
```

## Riesgos

- `models_cache.json` puede cambiar de estructura en versiones futuras de Codex.
- Puede no existir si Codex nunca descargo el catalogo.
- El modelo configurado en `config.toml` puede no estar en el cache.
- El servidor puede estar corriendo con otro usuario y leer otro `%USERPROFILE%`.
- La cache interna del servidor puede ocultar cambios por hasta 5 minutos.

## Manejo de Riesgos

- Si `models_cache.json` no existe o falla el parseo, usar fallback.
- Si `config.toml` no tiene `model`, ordenar por prioridad del cache.
- Si el modelo configurado no esta en cache, insertarlo al inicio como modelo custom:

```rust
AgentModel {
    id: preferred.to_string(),
    name: preferred.to_string(),
    description: Some("Configured in ~/.codex/config.toml".into()),
}
```

Esto permite usar modelos nuevos antes de que el cache los exponga.

## Criterio de Finalizacion

La tarea esta terminada cuando:

- El backend deja de depender de una lista Codex hardcodeada como fuente principal.
- `GET /api/setup/agents` devuelve `gpt-5.5` desde la configuracion/cache local de Codex.
- El modelo definido en `~/.codex/config.toml` aparece primero.
- Si el cache local falla, el fallback sigue funcionando.
- El runner sigue ejecutando Codex con `-m <modelo>`.
- `cargo test` o al menos `cargo check` pasan correctamente.
