Emmy Noether - calibration-history analytics for quantum processors

START
  Windows   Extract the ZIP file, then double-click emmy-noether.exe
  macOS     Extract, then double-click emmy-noether
  Linux     Extract, then run ./emmy-noether

The web interface opens in your browser (http://127.0.0.1:8080).
Sign in with user "emmynoether" and password "emmynoether".
Then choose "Import data" and upload a CSV or Excel file. If its columns are not
recognised, you can assign them in the next step.

Keep the program window open while you work. Closing it stops the program.

FIRST START
The programs are not signed yet, so the system may warn about an unknown
developer.
  Windows   "More info", then "Run anyway"
  macOS     System Settings > Privacy & Security > "Open Anyway"
SHA256SUMS.txt on the download page lists the checksums of all files.

YOUR DATA
Everything stays on this computer, in the file noether.db:
  Windows   %LOCALAPPDATA%\Emmy Noether
  macOS     ~/Library/Application Support/Emmy Noether
  Linux     ~/.local/share/emmy-noether

OWN PASSWORD
Set EMMY_NOETHER_USER and EMMY_NOETHER_PASSWORD in the environment before
starting. Do this before making the program reachable for other computers.

More: https://github.com/csae1152/emmy-noether/tree/main/server
