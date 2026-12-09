# A service's deploy config as written, in YAML, and as it runs, in JSON.
# Someone changed the running copy by hand. `compare` finds what drifted,
# whatever the two formats, key order or row order.
#
# In jake, run `source examples/config-drift.nu` from jake's folder. It
# writes both files to a folder in your temp directory and moves you into it.
# To start over, `cd -` back and source it again.
#
# Things to try:
# - Run `open deploy.yaml | compare (open deploy.json)`. Each difference is
#   a row: a changed version and timeout, a port changed on the service
#   with id 3, a new service and a new key, and a feature inserted in the
#   middle of the list. The replicas, 3 in one file and 3.0 in the other,
#   are equal, and so are the services listed in another order.
# - Run `check-drift`, which fails the way a script in CI would.
# - From a terminal, `jake compare <the folder>/deploy.yaml
#   <the folder>/deploy.json` starts jake on the comparison. The folder's
#   path is in jake's title bar.

const SANDBOX = $nu.temp-dir | path join jake-config-drift

# Fails when deploy.json has drifted from deploy.yaml.
def check-drift [] {
    let drift = open ($SANDBOX | path join deploy.yaml)
        | compare (open ($SANDBOX | path join deploy.json))
    if ($drift | is-not-empty) {
        error make {msg: $"deploy.json has drifted from deploy.yaml in ($drift | length) places"}
    }
}

# nushell won't delete the folder you're in.
if ($env.PWD | str starts-with $SANDBOX) {
    cd $nu.temp-dir
}
if ($SANDBOX | path exists) {
    rm --recursive --trash $SANDBOX
}
mkdir $SANDBOX

{
    name: shop-api
    version: "2.4.0"
    replicas: 3
    timeout_seconds: 30
    features: [search, checkout, wishlist]
    services: [
        {id: 1, name: db, port: 5432}
        {id: 2, name: cache, port: 6379}
        {id: 3, name: queue, port: 5672}
    ]
} | save ($SANDBOX | path join deploy.yaml)

{
    services: [
        {id: 2, name: cache, port: 6379}
        {id: 1, name: db, port: 5432}
        {id: 3, name: queue, port: 5673}
        {id: 4, name: search, port: 9200}
    ]
    replicas: 3.0
    name: shop-api
    version: "2.3.1"
    timeout_seconds: 45
    features: [search, recommendations, checkout, wishlist]
    debug: true
} | save ($SANDBOX | path join deploy.json)

cd $SANDBOX
