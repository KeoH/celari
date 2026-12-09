.DEFAULT_GOAL := help

CARGO    ?= cargo
PNPM     ?= pnpm
APP_PKG  := celari-app
DOCS_DIR := apps/docs

.PHONY: help \
	run run-release build build-release install-desktop package-linux \
	test test-crate check fmt fmt-check clippy ci \
	docs docs-install docs-dev docs-build docs-preview docs-screenshots docs-animations rustdoc \
	clean

help: ## Mostrar esta ayuda
	@printf "\033[1mCelari — Comandos disponibles\033[0m\n\n"
	@awk 'BEGIN {FS = ":.*##"} \
		/^##@/ { printf "\n\033[1;36m%s\033[0m\n", substr($$0, 5) } \
		/^[a-zA-Z0-9_-]+:.*##/ { printf "  \033[32m%-18s\033[0m %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@printf "\n"

##@ Aplicación
run: ## Ejecutar la aplicación en modo desarrollo
	$(CARGO) run -p $(APP_PKG)

run-release: ## Ejecutar la aplicación en modo release (optimizado)
	$(CARGO) run --release -p $(APP_PKG)

build: ## Compilar todo el workspace en modo debug
	$(CARGO) build --workspace

build-release: ## Compilar todo el workspace en modo release
	$(CARGO) build --workspace --release

package-linux: ## Compilar en release y generar instalables Linux (.deb, .tar.gz, .AppImage)
	$(CARGO) build --release -p celari-app -p celari-cli
	./packaging/linux/build-packages.sh

install-desktop: ## Instalar icono y lanzador .desktop para Ubuntu/Linux
	@mkdir -p "$(HOME)/.local/share/icons/hicolor/scalable/apps" "$(HOME)/.local/share/applications"
	@cp crates/celari-app/assets/celari.svg "$(HOME)/.local/share/icons/hicolor/scalable/apps/celari.svg"
	@BIN_PATH="$$(command -v celari-app 2>/dev/null || true)"; \
	if [ -z "$$BIN_PATH" ]; then \
		if [ -x "$(CURDIR)/target/release/celari-app" ]; then \
			BIN_PATH="$(CURDIR)/target/release/celari-app"; \
		else \
			BIN_PATH="$(CURDIR)/target/debug/celari-app"; \
		fi; \
	fi; \
	sed \
		-e "s|^Exec=.*|Exec=$$BIN_PATH|" \
		-e "s|^Icon=.*|Icon=$(HOME)/.local/share/icons/hicolor/scalable/apps/celari.svg|" \
		crates/celari-app/assets/celari.desktop > "$(HOME)/.local/share/applications/celari.desktop"
	@command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$(HOME)/.local/share/applications" || true
	@command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$(HOME)/.local/share/icons/hicolor" || true
	@echo "Icono y lanzador de Celari instalados en ~/.local/share/"

##@ Tests y Calidad
test: ## Ejecutar todos los tests del workspace
	$(CARGO) test --workspace

test-crate: ## Ejecutar tests de un crate (uso: make test-crate CRATE=celari-vector)
	@test -n "$(CRATE)" || (echo "Error: especifica CRATE=<nombre> (ej: make test-crate CRATE=celari-vector)" && exit 1)
	$(CARGO) test -p $(CRATE)

check: ## Comprobar compilación de todos los targets del workspace
	$(CARGO) check --workspace --all-targets

fmt: ## Formatear el código Rust con rustfmt
	$(CARGO) fmt --all

fmt-check: ## Comprobar formato sin modificar archivos
	$(CARGO) fmt --all -- --check

clippy: ## Ejecutar Clippy en todos los targets del workspace
	$(CARGO) clippy --workspace --all-targets

ci: fmt-check check clippy test ## Ejecutar comprobaciones completas (formato, check, clippy y tests)

##@ Documentación
docs-install: ## Instalar dependencias de la web de documentación (pnpm)
	$(PNPM) --dir $(DOCS_DIR) install

docs: docs-dev ## Alias de docs-dev (servidor local de documentación)

docs-dev: ## Iniciar servidor de desarrollo de documentación (Astro)
	$(PNPM) --dir $(DOCS_DIR) dev

docs-build: ## Compilar la web de documentación para producción
	$(PNPM) --dir $(DOCS_DIR) build

docs-preview: ## Previsualizar la build de documentación
	$(PNPM) --dir $(DOCS_DIR) preview

docs-screenshots: ## Capturar capturas de la app para la documentación
	$(PNPM) --dir $(DOCS_DIR) run capture-screenshots

docs-animations: ## Renderizar animaciones Hyperframes para la documentación
	$(PNPM) --dir $(DOCS_DIR) run render-animations

rustdoc: ## Generar y abrir documentación Rust (cargo doc)
	$(CARGO) doc --workspace --no-deps --open

##@ Utilidades
clean: ## Limpiar artefactos de compilación (target, dist y docs/dist)
	$(CARGO) clean
	rm -rf dist $(DOCS_DIR)/dist
