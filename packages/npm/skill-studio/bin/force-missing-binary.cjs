"use strict";
// Preload for skill-studio.test.cjs: every platform package resolve fails so the
// launcher takes the missing-binary path without touching a real install.
const Module = require("node:module");
const original = Module._resolveFilename;
Module._resolveFilename = function resolveFilename(request, parent, isMain, options) {
  if (String(request).startsWith("@skill-studio/cli-")) {
    const error = new Error(`Cannot find module '${request}'`);
    error.code = "MODULE_NOT_FOUND";
    throw error;
  }
  return original.call(this, request, parent, isMain, options);
};
