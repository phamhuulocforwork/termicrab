# Shared sshd image for the primary, bastion and internal SSH targets.
# Pin the base image by digest so CI rebuilds are reproducible.
FROM alpine:3.20@sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc

# openssh-server 9.7_p1-r6 is what alpine:3.20 resolves to at the pinned
# digest. internal-sftp ships inside sshd, so openssh-sftp-server is not needed.
RUN apk add --no-cache openssh-server

COPY config/entrypoint.sh /usr/local/bin/lab-entrypoint
RUN chmod 755 /usr/local/bin/lab-entrypoint

EXPOSE 22
ENTRYPOINT ["/usr/local/bin/lab-entrypoint"]
