#!/usr/bin/env bash

mkdir -p generated
rm -rf generated/*
sidex generate json-schema generated/

mkdir -p ../../../schemas
cp generated/rugix_bakery.compliance.FileInventory.schema.json ../../../schemas/rugix-bakery-files.schema.json
cp generated/rugix_bakery.compliance.ComplianceReport.schema.json ../../../schemas/rugix-bakery-compliance.schema.json
cp generated/rugix_bakery.components.Inventory.schema.json ../../../schemas/rugix-bakery-components.schema.json
cp generated/rugix_bakery.components.Component.schema.json ../../../schemas/rugix-bakery-component.schema.json
cp generated/rugix_bakery.licenses.LicenseReport.schema.json ../../../schemas/rugix-bakery-licenses.schema.json
cp generated/rugix_bakery.projects.ProjectConfig.schema.json ../../../schemas/rugix-bakery-project.schema.json
cp generated/rugix_bakery.layers.LayerConfig.schema.json ../../../schemas/rugix-bakery-layer.schema.json
cp generated/rugix_bakery.mixins.MixinConfig.schema.json ../../../schemas/rugix-bakery-mixin.schema.json
cp generated/rugix_bakery.recipes.RecipeConfig.schema.json ../../../schemas/rugix-bakery-recipe.schema.json
cp generated/rugix_bakery.tests.TestConfig.schema.json ../../../schemas/rugix-bakery-test.schema.json
cp generated/rugix_bakery.repositories.RepositoryConfig.schema.json ../../../schemas/rugix-bakery-repository.schema.json

cp generated/rugix_bakery.rules.RuleDefinition.schema.json ../../../schemas/rugix-bakery-rule.schema.json
cp generated/rugix_bakery.catalog.DefinitionCatalog.schema.json ../../../schemas/rugix-bakery-definition-catalog.schema.json
cp generated/rugix_bakery.catalog.DefinitionInfo.schema.json ../../../schemas/rugix-bakery-definition-info.schema.json
cp generated/rugix_bakery.sources.SourceManifest.schema.json ../../../schemas/rugix-bakery-source-manifest.schema.json
cp generated/rugix_bakery.templates.TemplateManifest.schema.json ../../../schemas/rugix-templates.schema.json
cp generated/rugix_bakery.inputs.Lockfile.schema.json ../../../schemas/rugix-bakery-lockfile.schema.json
cp generated/rugix_bakery.inputs.BuildManifest.schema.json ../../../schemas/rugix-bakery-build-manifest.schema.json
