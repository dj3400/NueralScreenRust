# native

The original NeuralScreen v2.7.3 worker and NVIDIA NGX runtime DLLs are not redistributed in this repository because they are large proprietary NVIDIA binaries (nvngx_dlssnr.dll is 158 MB and native/libraries/nvngx_dlssnr.dll is 254 MB).

Copy the complete `native\` folder from your NeuralScreen v2.7.3-full distribution next to `NeuralScreenRust.exe` (or into your installed app directory, default `%USERPROFILE%\Downloads\NeuralScreen-Rust`). Expected files: `nvngx.dll`, `nvngx_dlssnr.dll`, `nvngx_dlssg.dll`, `Spout.dll`, `SpoutDX.dll`, `neuralscreen.ico`, `libraries\nvngx_dlssnr.dll`, `libraries\README.md`.


