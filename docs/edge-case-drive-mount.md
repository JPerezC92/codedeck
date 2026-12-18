# Proyectos en discos que exigen autenticación

Fecha: 2026-12-10

## Síntoma original

Un proyecto directo guardado como:

```
/run/media/jperez/PENDIENTE1/Belcorp/tickets
```

se abría en VS Code como una ventana/proyecto en blanco. El disco no estaba
montado y el sistema pedía contraseña en el primer acceso.

## Causa raíz

1. `build_row()` no comprobaba que el proyecto directo existiera.
2. El doble clic y el botón "abrir" llamaban directamente a `open_in_code()`.
3. `open_in_code()` ejecutaba `code -n <ruta>` sin verificar la ruta y
   descartaba stdout/stderr. VS Code recibía una ruta inexistente y abría un
   workspace vacío.
4. `direct_children()` silenciaba los errores de lectura.

La contraseña no era de cifrado: los volúmenes son NTFS sobre discos SATA
internos (`HintSystem=true`) y udisks2 pide autorización polkit para montarlos
(`org.freedesktop.udisks2.filesystem-mount-system`, con `auth_admin_keep` en
sesión activa).

## Solución implementada

`open_project()` sustituye la llamada directa a VS Code:

1. Si la carpeta existe, abre VS Code y recuerda el UUID del volumen.
2. Si no existe, enumera los filesystems de udisks2 por D-Bus
   (`org.freedesktop.UDisks2` / `org.freedesktop.UDisks2.Filesystem`).
3. Resuelve el volumen:
   - por el UUID guardado en `config.volume_ids` (lo normal tras el primer
     uso);
   - si no hay UUID, por la etiqueta del punto de montaje
     (`/run/media/<user>/<label>`), aceptando el sufijo numérico que udisks2
     añade cuando hay etiquetas duplicadas (`PENDIENTE`, `PENDIENTE1`...).
4. Llama a `Filesystem.Mount` con
   `ALLOW_INTERACTIVE_AUTHORIZATION` y `auth.no_user_interaction=false`.
   udisks2 consulta a polkit y el agente de KDE muestra el diálogo de
   contraseña. La llamada espera hasta 10 minutos a que el usuario responda.
5. Cuando el volumen está montado, reconstruye la ruta con el punto de montaje
   real (por si udisks2 eligió otro nombre) y abre VS Code.
6. Si el volumen ya estaba montado, usa sus puntos de montaje directamente:
   `Mount` devuelve `AlreadyMounted` en ese caso.
7. Si varios discos comparten etiqueta, muestra un diálogo para elegir el
   disco; tras montarlo se guarda su UUID y las siguientes aperturas son
   automáticas.
8. Si se cancela la autenticación o el montaje falla, muestra un toast y no
   abre ninguna ventana vacía.

La UI también marca los proyectos no disponibles con `· not available`.

### Persistencia

`Config` incluye ahora:

```json
{
  "entries": [...],
  "volume_ids": {
    "/run/media/jperez/PENDIENTE1/Belcorp/tickets": "26EADE20EADDEC55"
  }
}
```

`volume_ids` es opcional y se omite del JSON cuando está vacío. Se rellena:

- al agregar un proyecto mientras la carpeta es accesible;
- al abrir un proyecto accesible cuya entrada todavía no tenga UUID;
- tras un montaje correcto.

## Pruebas

```bash
cargo test
cargo test -- --ignored --nocapture   # consulta udisks2 real
```

Las pruebas cubren la extracción del nombre de volumen, la reconstrucción de
la ruta con el punto de montaje real, el emparejamiento de etiquetas con sufijo
numérico y la enumeración real de volúmenes de udisks2.

## Limitaciones

- Requiere udisks2 y un agente polkit activo (KDE Plasma lo trae). Si no hay
  agente, el montaje devolverá `NotAuthorized` y se mostrará el error.
- Si el disco no está conectado, no hay nada que montar; se informa en vez de
  abrir un proyecto vacío.
- La primera apertura de una entrada antigua sin UUID y con varias etiquetas
  duplicadas pide elegir el disco una vez; después queda recordado por UUID.
