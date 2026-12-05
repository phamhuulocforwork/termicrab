SFTP fixtures for the termicrab SSH integration lab.

These files are copied into /home/sftpuser on the first container start.
Tests create their own UUID-named directories, so they never depend on the
contents of these files being untouched.
