//! A P-256 key in memory, standing in for the one the Secure Enclave holds.
use periscope_mac::device::DeviceKey;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

pub struct SoftKey(EcdsaKeyPair);

impl SoftKey {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let rng = SystemRandom::new();
        let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        SoftKey(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, made.as_ref(), &rng).unwrap())
    }
}

impl DeviceKey for SoftKey {
    fn public_key(&self) -> Vec<u8> {
        self.0.public_key().as_ref().to_vec()
    }
    fn sign(&self, message: Vec<u8>) -> Option<Vec<u8>> {
        Some(self.0.sign(&SystemRandom::new(), &message).ok()?.as_ref().to_vec())
    }
}
