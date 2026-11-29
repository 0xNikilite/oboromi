#pragma once

#include <string>
#include <vector>

namespace RustBridge {

// Runs the A64 CPU test suite
std::vector<std::string> runCpuTests();

// Runs the SM86 GPU decoder/translation test suite
std::vector<std::string> runGpuTests();

std::vector<std::string> runHomebrew(const char *path);

}
